import { useEffect, useState } from 'react';
import type { VideoProjectEntry } from '../../contracts/os.ts';
import { detectBridgeMode } from '../../lib/bridge/core.ts';
import {
  applyAssetToProject,
  listGlobalAssets,
  restoreGlobalAsset,
  trashGlobalAsset,
  upsertGlobalAsset,
  type GlobalAssetRecord,
  type UpsertGlobalAssetRequest,
} from '../../lib/bridge/platform.ts';
import { CloseIcon } from '../../shell/Icons.tsx';
import { previewVideoStudio } from '../../studios/video/ports/videoStudioPort.ts';
import { AssetForm } from './AssetForm.tsx';
import { AssetCover, AssetDetail } from './AssetDetail.tsx';
import { assetKindLabels, assetPreviewUrl, getAssetKind } from './assetFields.ts';
import '/src/stages/assets/assets.css';

export interface AssetHubStageProps {
  videoProjects: VideoProjectEntry[];
  onApplyToProject?: (assetId: string, workspaceId: string) => Promise<void> | void;
}

const tabs = [
  ['all', '全部'],
  ['picture', '画面'],
  ['shot', '镜头'],
  ['voice', '音色'],
  ['template', '模板'],
  ['trash', '回收站'],
] as const;

type Tab = (typeof tabs)[number][0];

const projectKinds = {
  picture: 'image',
  shot: 'video',
  audio: 'audio',
  voice: 'voice',
  template: 'composition',
} as const;

export function AssetHubStage({ videoProjects, onApplyToProject }: AssetHubStageProps) {
  const [tab, setTab] = useState<Tab>('all');
  const [query, setQuery] = useState('');
  const [records, setRecords] = useState<GlobalAssetRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [editing, setEditing] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const [loadError, setLoadError] = useState('');
  const [message, setMessage] = useState<{ text: string; error?: boolean } | null>(null);
  const inTrash = tab === 'trash';

  useEffect(() => {
    let current = true;
    setLoading(true);
    setLoadError('');
    void listGlobalAssets({ include_trashed: inTrash })
      .then((items) => { if (current) setRecords(items); })
      .catch((error) => { if (current) setLoadError(String(error)); })
      .finally(() => { if (current) setLoading(false); });
    return () => { current = false; };
  }, [inTrash, reload]);

  const needle = query.trim().toLowerCase();
  const visible = records.filter((asset) => {
    const categoryMatches = tab === 'all' || tab === 'trash' || getAssetKind(asset) === tab;
    const matches = [asset.title, asset.summary, asset.pack, ...asset.tags].join(' ').toLowerCase();
    return asset.trashed === inTrash && categoryMatches && matches.includes(needle);
  });
  const selected = records.find((asset) => asset.id === selectedId && asset.trashed === inTrash);

  function selectTab(value: Tab) {
    if (value === tab) return;
    setTab(value);
    setSelectedId(null);
    setEditing(false);
    setCreating(false);
  }

  async function save(request: UpsertGlobalAssetRequest) {
    setBusy(true);
    try {
      const asset = await upsertGlobalAsset(request);
      if (!request.id) setQuery('');
      if (tab !== 'all' && (getAssetKind(asset) !== tab || inTrash)) setTab('all');
      setRecords((current) => [asset, ...current.filter((item) => item.id !== asset.id)]);
      setSelectedId(asset.id);
      setCreating(false);
      setEditing(false);
      setMessage({ text: request.id ? '资产已更新' : '资产已录入' });
    } finally {
      setBusy(false);
    }
  }

  async function changeTrash(asset: GlobalAssetRecord) {
    const wasTrashed = asset.trashed;
    setBusy(true);
    setMessage(null);
    try {
      if (wasTrashed) await restoreGlobalAsset(asset.id);
      else await trashGlobalAsset(asset.id);
      setRecords((current) => current.filter((item) => item.id !== asset.id));
      setSelectedId(null);
      setMessage({ text: wasTrashed ? '资产已恢复' : '资产已移入回收站' });
    } catch (error) {
      setMessage({ text: String(error), error: true });
    } finally {
      setBusy(false);
    }
  }

  async function apply(asset: GlobalAssetRecord, workspaceId: string) {
    setBusy(true);
    setMessage(null);
    let applied = false;
    try {
      const result = await applyAssetToProject(asset.id, workspaceId);
      if (!detectBridgeMode().kernelConnected) {
        const preview = assetPreviewUrl(asset.preview_url);
        const kind = getAssetKind(asset);
        await previewVideoStudio.placeLibraryAsset(
          workspaceId,
          result.target_rel_path,
          preview || kind === 'template' || kind === 'voice' ? projectKinds[kind] : 'text',
          { title: asset.title, category: kind, summary: asset.summary, tags: asset.tags, metadata: asset.metadata_json },
          preview,
        );
      }
      applied = true;
      await onApplyToProject?.(asset.id, workspaceId);
      setMessage({ text: '资产已用到项目' });
    } catch (error) {
      setMessage({ text: applied ? `资产已用到项目，刷新失败：${String(error)}` : String(error), error: true });
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="space-view asset-hub-shell" data-testid="asset-hub-stage">
      <header className="asset-hub-topbar" style={{ overflowX: 'auto' }}>
        <div role="group" aria-label="资产分类" style={{ display: 'flex', gap: 4, whiteSpace: 'nowrap' }}>
          {tabs.map(([value, label]) => (
            <button
              key={value}
              type="button"
              className="btn-inst"
              aria-pressed={tab === value}
              disabled={busy}
              onClick={() => selectTab(value)}
            >
              {label}
            </button>
          ))}
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, whiteSpace: 'nowrap' }}>
          <input
            type="search"
            className="input"
            aria-label="搜索资产"
            placeholder="搜索资产"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
          {!inTrash && (
            <button type="button" className="btn-ink" disabled={busy || loading || !!loadError} onClick={() => {
              setCreating((current) => !current);
              setSelectedId(null);
              setEditing(false);
            }}>
              + 录入资产
            </button>
          )}
        </div>
      </header>
      <div className="asset-hub-body">
        <div className="asset-hub-grid-scroll" aria-busy={loading}>
          {message && <p role={message.error ? 'alert' : 'status'} style={{ color: message.error ? 'var(--crit)' : 'var(--ok-soft)' }}>{message.text}</p>}
          {creating && (
            <div style={{ paddingBottom: 16, marginBottom: 16, borderBottom: '1px solid var(--line)' }}>
              <AssetForm
                initialKind={tab === 'all' || tab === 'trash' ? 'picture' : tab}
                busy={busy}
                onSave={save}
                onCancel={() => setCreating(false)}
              />
            </div>
          )}
          {loading ? <p className="dim" role="status">正在加载资产…</p> : loadError ? (
            <>
              <p role="alert">{loadError}</p>
              <button type="button" className="btn-inst" onClick={() => setReload((n) => n + 1)}>重试</button>
            </>
          ) : visible.length === 0 ? (
            <p className="dim">{needle ? '没有匹配的资产' : inTrash ? '回收站为空' : '当前分类暂无资产'}</p>
          ) : null}
          <div className="asset-hub-grid" style={{ gridTemplateColumns: 'repeat(auto-fill, minmax(min(100%, 210px), 260px))' }}>
            {!loading && !loadError && visible.map((asset) => (
              <button
                key={asset.id}
                type="button"
                className={`asset-card${asset.id === selectedId ? ' is-selected' : ''}`}
                aria-pressed={asset.id === selectedId}
                disabled={busy}
                onClick={() => {
                  setSelectedId(asset.id);
                  setEditing(false);
                  setCreating(false);
                }}
              >
                <AssetCover asset={asset} card />
                <span className="asset-card-meta">
                  <strong>{asset.title}</strong>
                  <small className="dim">{assetKindLabels[getAssetKind(asset)]} · {asset.pack}</small>
                </span>
              </button>
            ))}
          </div>
        </div>
        {selected && (
          <aside
            className="asset-hub-drawer asset-detail-drawer"
            aria-label="资产详情"
            style={{ width: 'min(340px, 52%)', scrollbarGutter: 'stable' }}
          >
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
              <strong className="ellipsis">{selected.title}</strong>
              <button type="button" className="btn-ghost" aria-label="关闭资产详情" disabled={busy} onClick={() => setSelectedId(null)}>
                <CloseIcon />
              </button>
            </div>
            {editing ? (
              <AssetForm key={selected.id} asset={selected} busy={busy} onSave={save} onCancel={() => setEditing(false)} />
            ) : (
              <AssetDetail
                key={selected.id}
                asset={selected}
                videoProjects={videoProjects}
                busy={busy}
                onEdit={() => setEditing(true)}
                onChangeTrash={() => void changeTrash(selected)}
                onApply={(workspaceId) => void apply(selected, workspaceId)}
              />
            )}
          </aside>
        )}
      </div>
    </section>
  );
}
