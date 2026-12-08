import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useOptionalOperationsCatalog } from '../../app/contexts/OperationsCatalogContext.tsx';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
  usePortalModalInert,
} from '../../app/contexts/ShellNavigationContext.tsx';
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
import { BackArrowIcon, CloseIcon } from '../../shell/Icons.tsx';
import { getOrCreateDarkroomPortalRoot } from '../../shell/shellTelemetryHelpers.ts';
import { previewVideoStudio } from '../../studios/video/ports/videoStudioPort.ts';
import { AssetForm } from './AssetForm.tsx';
import { AssetCover, AssetDetail } from './AssetDetail.tsx';
import { assetKindLabels, assetPreviewUrl, getAssetKind } from './assetFields.ts';
import {
  createEmptyTrashSnapshot,
  executeLockedBatchTrashDelete,
  type EmptyTrashSnapshot,
} from './assetTrashBatch.ts';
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
  const [emptyTrashModal, setEmptyTrashModal] = useState<EmptyTrashSnapshot | null>(null);
  const [confirmPermanentDelete, setConfirmPermanentDelete] = useState<GlobalAssetRecord | null>(null);
  const [permanentDeleteError, setPermanentDeleteError] = useState('');
  const [cardMenu, setCardMenu] = useState<{ x: number; y: number; asset: GlobalAssetRecord } | null>(null);
  const permDialogRef = useRef<HTMLDivElement | null>(null);
  const permOpenerRef = useRef<HTMLElement | null>(null);
  const ops = useOptionalOperationsCatalog();
  const hasShellNav = Boolean(useOptionalShellNavigation());
  const inTrash = tab === 'trash';
  usePortalModalInert(Boolean(emptyTrashModal || confirmPermanentDelete));

  useEscapeLayer(
    2,
    Boolean(emptyTrashModal),
    () => {
      if (busy) return true;
      setEmptyTrashModal(null);
      return true;
    },
    'asset-empty-trash',
  );

  useEscapeLayer(
    2,
    Boolean(confirmPermanentDelete),
    () => {
      if (busy) return true;
      setConfirmPermanentDelete(null);
      setPermanentDeleteError('');
      return true;
    },
    'asset-perm-delete',
  );

  useEscapeLayer(
    2,
    Boolean(cardMenu),
    () => {
      setCardMenu(null);
      return true;
    },
    'asset-card-menu',
  );

  useEffect(() => {
    if (!confirmPermanentDelete) {
      const opener = permOpenerRef.current;
      permOpenerRef.current = null;
      if (opener && opener.isConnected) opener.focus({ preventScroll: true });
      return;
    }
    permOpenerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const raf = requestAnimationFrame(() => {
      const cancelBtn = permDialogRef.current?.querySelector<HTMLButtonElement>('button.btn-ghost');
      (cancelBtn ?? permDialogRef.current)?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(raf);
  }, [confirmPermanentDelete]);

  useEffect(() => {
    if (!cardMenu) return;
    const close = () => setCardMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') setCardMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [cardMenu, hasShellNav]);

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
  const isFiltered = needle.length > 0;
  const visible = records.filter((asset) => {
    const categoryMatches = tab === 'all' || tab === 'trash' || getAssetKind(asset) === tab;
    const matches = [asset.title, asset.summary, asset.pack, ...asset.tags].join(' ').toLowerCase();
    return asset.trashed === inTrash && categoryMatches && matches.includes(needle);
  });
  const selected = records.find((asset) => asset.id === selectedId && asset.trashed === inTrash);
  const gridScrollRef = useRef<HTMLDivElement | null>(null);
  const handleBackToGrid = () => {
    setSelectedId(null);
    setEditing(false);
    requestAnimationFrame(() => {
      const firstCard = gridScrollRef.current?.querySelector<HTMLButtonElement>('.asset-card');
      firstCard?.focus({ preventScroll: true });
    });
  };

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

  async function changeTrash(asset: GlobalAssetRecord, permanent = false): Promise<boolean> {
    const wasTrashed = asset.trashed;
    setBusy(true);
    setMessage(null);
    if (permanent) setPermanentDeleteError('');
    try {
      if (wasTrashed && !permanent) await restoreGlobalAsset(asset.id);
      else await trashGlobalAsset(asset.id, permanent);
      setRecords((current) => current.filter((item) => item.id !== asset.id));
      setSelectedId((prev) => (prev === asset.id ? null : prev));
      setMessage({ text: permanent ? '已彻底删除资产' : wasTrashed ? '资产已恢复' : '资产已移入回收站' });
      return true;
    } catch (error) {
      const errText = error instanceof Error ? error.message : String(error);
      if (permanent) setPermanentDeleteError(errText);
      else setMessage({ text: errText, error: true });
      return false;
    } finally {
      setBusy(false);
    }
  }

  function requestPermanentDelete(asset: GlobalAssetRecord) {
    setPermanentDeleteError('');
    setConfirmPermanentDelete(asset);
  }

  async function confirmSinglePermanentDelete() {
    if (!confirmPermanentDelete || busy) return;
    const ok = await changeTrash(confirmPermanentDelete, true);
    if (ok) {
      setConfirmPermanentDelete(null);
      setPermanentDeleteError('');
    }
  }

  async function restoreAllTrash() {
    if (!visible.length || busy) return;
    setBusy(true);
    setMessage(null);
    try {
      await Promise.all(visible.map((item) => restoreGlobalAsset(item.id)));
      const ids = new Set(visible.map((item) => item.id));
      setRecords((current) => current.filter((item) => !ids.has(item.id)));
      setSelectedId(null);
      setMessage({ text: `已恢复 ${visible.length} 项资产` });
    } catch (error) {
      setMessage({ text: String(error), error: true });
    } finally {
      setBusy(false);
    }
  }

  async function emptyTrash() {
    if (!emptyTrashModal || emptyTrashModal.count === 0 || busy) return;
    setBusy(true);
    setMessage(null);
    try {
      const outcome = await executeLockedBatchTrashDelete(emptyTrashModal, (id) =>
        trashGlobalAsset(id, true),
      );
      if (outcome.succeededIds.length > 0) {
        const removedSet = new Set(outcome.succeededIds);
        setRecords((current) => current.filter((item) => !removedSet.has(item.id)));
        if (selectedId && removedSet.has(selectedId)) {
          setSelectedId(null);
        }
      }
      if (outcome.remainingSnapshot) {
        setEmptyTrashModal(outcome.remainingSnapshot);
        setMessage({ text: outcome.summaryMessage, error: true });
      } else {
        setEmptyTrashModal(null);
        setMessage({ text: outcome.summaryMessage });
      }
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
      const kernelConnected = ops ? ops.bridge.kernelConnected : detectBridgeMode().kernelConnected;
      if (!kernelConnected) {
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

  const portalTarget =
    emptyTrashModal || confirmPermanentDelete ? getOrCreateDarkroomPortalRoot() : null;

  return (
    <section
      className={`space-view asset-hub-shell${selected ? ' has-selection' : ''}`}
      data-testid="asset-hub-stage"
    >
      <header className="asset-hub-topbar">
        <div
          className="seg"
          role="tablist"
          aria-label="资产分类"
          style={{ gridTemplateColumns: 'repeat(6, minmax(0, 1fr))', flex: 'none' }}
        >
          {tabs.map(([value, label]) => (
            <button
              key={value}
              type="button"
              role="tab"
              className="seg-btn"
              aria-selected={tab === value}
              disabled={busy}
              onClick={() => {
                setEmptyTrashModal(null);
                selectTab(value);
              }}
            >
              {label}
            </button>
          ))}
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, whiteSpace: 'nowrap' }}>
          <input
            type="search"
            className="dk-input"
            aria-label="搜索资产"
            placeholder="搜索资产"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
          {inTrash && visible.length > 0 && (
            <div className="action-row">
              <button type="button" className="btn-xs" disabled={busy} onClick={() => void restoreAllTrash()}>
                批量恢复 ({visible.length})
              </button>
              <button
                type="button"
                className="btn-danger"
                disabled={busy}
                aria-label={
                  isFiltered
                    ? `永久删除筛选结果 (${visible.length}) / Delete filtered items`
                    : `清空回收站 (${visible.length})`
                }
                onClick={() => setEmptyTrashModal(createEmptyTrashSnapshot(visible, { isFiltered }))}
              >
                {isFiltered ? `永久删除筛选结果 (${visible.length})` : '清空回收站'}
              </button>
            </div>
          )}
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
        <div className="asset-hub-grid-scroll" ref={gridScrollRef} aria-busy={loading}>
          {message && (
            <p role={message.error ? 'alert' : 'status'} style={{ color: message.error ? 'var(--crit-soft)' : 'var(--ok-soft)' }}>
              {message.text}
            </p>
          )}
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
            <div className="error-banner" role="alert">
              <span>{loadError}</span>
              <button type="button" className="btn-xs" onClick={() => setReload((n) => n + 1)}>重试</button>
            </div>
          ) : visible.length === 0 ? (
            <div className="all-clear-line">
              <span className="dim">{needle ? '没有匹配的资产' : inTrash ? '回收站为空' : '当前分类暂无资产'}</span>
              {!inTrash && !needle && (
                <button
                  type="button"
                  className="btn-ink"
                  onClick={() => {
                    setCreating(true);
                    setSelectedId(null);
                    setEditing(false);
                  }}
                >
                  + 录入首个资产
                </button>
              )}
            </div>
          ) : null}
          <div className="asset-hub-grid" style={{ gridTemplateColumns: 'repeat(auto-fill, minmax(min(100%, 210px), 260px))' }}>
            {!loading && !loadError && visible.map((asset) => {
              const kind = getAssetKind(asset);
              return (
                <button
                  key={asset.id}
                  type="button"
                  draggable={!inTrash}
                  className={`asset-card${asset.id === selectedId ? ' is-selected' : ''}`}
                  aria-pressed={asset.id === selectedId}
                  disabled={busy}
                  onDragStart={(e) => {
                    if (inTrash) return;
                    e.dataTransfer.setData(
                      'application/x-meridian-asset',
                      JSON.stringify({
                        asset: asset.source_rel_path || asset.id,
                        label: asset.title,
                        kind: projectKinds[kind] ?? 'file',
                      }),
                    );
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    setCardMenu({ x: e.clientX, y: e.clientY, asset });
                  }}
                  onClick={() => {
                    setSelectedId(asset.id);
                    setEditing(false);
                    setCreating(false);
                  }}
                >
                  <AssetCover asset={asset} card />
                  <span className="asset-card-meta">
                    <strong>{asset.title}</strong>
                    <small className="dim">{assetKindLabels[kind]} · {asset.pack}</small>
                  </span>
                </button>
              );
            })}
          </div>
        </div>
        {selected && (
          <aside
            className="asset-hub-drawer asset-detail-drawer"
            aria-label="资产详情"
          >
            <div className="asset-detail-head">
              <button
                type="button"
                className="btn-ghost is-compact asset-detail-back"
                aria-label="返回资产列表"
                disabled={busy}
                onClick={handleBackToGrid}
              >
                <BackArrowIcon size={12} />
                <span>返回列表</span>
              </button>
              <strong className="ellipsis asset-detail-title">{selected.title}</strong>
              <button
                type="button"
                className="icon-btn asset-detail-close"
                aria-label="关闭资产详情"
                disabled={busy}
                onClick={() => setSelectedId(null)}
              >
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
                onPermanentDelete={() => requestPermanentDelete(selected)}
                onApply={(workspaceId) => void apply(selected, workspaceId)}
              />
            )}
          </aside>
        )}
      </div>
      {cardMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{
            left: Math.min(cardMenu.x, window.innerWidth - 180),
            top: Math.min(cardMenu.y, window.innerHeight - 130),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="vw-context-menu-item"
            onClick={() => {
              const target = cardMenu.asset;
              setCardMenu(null);
              setSelectedId(target.id);
              setEditing(false);
            }}
          >
            查看详情
          </button>
          {!cardMenu.asset.trashed && (
            <button
              type="button"
              role="menuitem"
              className="vw-context-menu-item"
              onClick={() => {
                const target = cardMenu.asset;
                setCardMenu(null);
                setSelectedId(target.id);
                setEditing(true);
              }}
            >
              编辑资产
            </button>
          )}
          <button
            type="button"
            role="menuitem"
            className={`vw-context-menu-item ${cardMenu.asset.trashed ? '' : 'is-danger'}`}
            onClick={() => {
              const target = cardMenu.asset;
              setCardMenu(null);
              void changeTrash(target);
            }}
          >
            {cardMenu.asset.trashed ? '恢复资产' : '移入回收站'}
          </button>
          {cardMenu.asset.trashed && (
            <button
              type="button"
              role="menuitem"
              className="vw-context-menu-item is-danger"
              onClick={() => {
                const target = cardMenu.asset;
                setCardMenu(null);
                requestPermanentDelete(target);
              }}
            >
              彻底删除
            </button>
          )}
        </div>
      )}
      {emptyTrashModal && portalTarget && createPortal(
        <div
          className="vw-modal-scrim"
          role="presentation"
          onClick={(e) => {
            if (e.target === e.currentTarget && !busy) {
              setEmptyTrashModal(null);
            }
          }}
        >
          <div
            tabIndex={-1}
            className="vw-modal"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="asset-empty-trash-title"
            style={{ width: 'min(460px, calc(100vw - 32px))', padding: 18 }}
          >
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
              <strong id="asset-empty-trash-title">
                {emptyTrashModal.isFiltered ? '确认永久删除筛选结果' : '确认清空回收站'}
              </strong>
              <button
                type="button"
                className="icon-btn"
                aria-label="关闭确认窗口"
                disabled={busy}
                onClick={() => setEmptyTrashModal(null)}
              >
                <CloseIcon />
              </button>
            </div>
            <p className="dim" style={{ margin: '10px 0 6px', fontSize: 13 }}>
              {emptyTrashModal.isFiltered ? (
                <>
                  即将永久删除当前筛选命中的 <strong style={{ color: 'var(--fg)' }}>{emptyTrashModal.count}</strong> 项回收站资产（Delete filtered items）。
                </>
              ) : (
                <>
                  即将永久删除回收站中的 <strong style={{ color: 'var(--fg)' }}>{emptyTrashModal.count}</strong> 项资产。
                </>
              )}
            </p>
            <p className="dim" style={{ margin: '0 0 8px', fontSize: 12 }}>
              列表已按打开弹窗时的筛选快照锁定，仅删除以下 {emptyTrashModal.count} 项，不可恢复：
            </p>
            <ul className="asset-trash-confirm-list" aria-label="即将删除的资产名称">
              {emptyTrashModal.ids.map((id) => (
                <li key={id} className="ellipsis">
                  {emptyTrashModal.titlesById[id] ?? id}
                </li>
              ))}
            </ul>
            {emptyTrashModal.errorSummary && (
              <div className="error-banner" role="alert" style={{ marginBottom: 10 }}>
                <span>{emptyTrashModal.errorSummary}</span>
              </div>
            )}
            <div className="action-row" style={{ justifyContent: 'flex-end' }}>
              <button
                type="button"
                className="btn-ghost"
                disabled={busy}
                onClick={() => setEmptyTrashModal(null)}
              >
                取消
              </button>
              <button
                type="button"
                className="btn-danger"
                disabled={busy || emptyTrashModal.count === 0}
                onClick={() => void emptyTrash()}
              >
                {busy
                  ? '正在批量删除…'
                  : emptyTrashModal.failedIds.length > 0
                    ? `重试失败项 (${emptyTrashModal.count})`
                    : `确认永久删除 (${emptyTrashModal.count})`}
              </button>
            </div>
          </div>
        </div>,
        portalTarget,
      )}
      {confirmPermanentDelete && portalTarget && createPortal(
        <div
          className="vw-modal-scrim"
          role="presentation"
          onClick={(e) => {
            if (e.target === e.currentTarget && !busy) {
              setConfirmPermanentDelete(null);
              setPermanentDeleteError('');
            }
          }}
        >
          <div
            ref={permDialogRef}
            tabIndex={-1}
            className="vw-modal"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="asset-perm-del-title"
            style={{ width: 'min(440px, calc(100vw - 32px))', padding: 18 }}
          >
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
              <strong id="asset-perm-del-title">确认彻底删除资产</strong>
              <button
                type="button"
                className="icon-btn"
                aria-label="关闭确认窗口"
                disabled={busy}
                onClick={() => {
                  setConfirmPermanentDelete(null);
                  setPermanentDeleteError('');
                }}
              >
                <CloseIcon />
              </button>
            </div>
            <p className="dim" style={{ margin: '10px 0 6px', fontSize: 13 }}>
              即将永久删除资产「<strong style={{ color: 'var(--fg)' }}>{confirmPermanentDelete.title}</strong>」。
            </p>
            <p className="dim" style={{ margin: '0 0 12px', fontSize: 12 }}>
              此操作不可撤销，将从全局资产库与本地存储索引中永久清除；已复制到各视频项目目录的独立素材文件不受影响。
            </p>
            {permanentDeleteError && (
              <div className="error-banner" role="alert" style={{ marginBottom: 12 }}>
                <span>{permanentDeleteError}</span>
              </div>
            )}
            <div className="action-row" style={{ justifyContent: 'flex-end' }}>
              <button
                type="button"
                className="btn-ghost"
                disabled={busy}
                onClick={() => {
                  setConfirmPermanentDelete(null);
                  setPermanentDeleteError('');
                }}
              >
                取消
              </button>
              <button
                type="button"
                className="btn-danger"
                disabled={busy}
                onClick={() => void confirmSinglePermanentDelete()}
              >
                {busy ? '正在彻底删除…' : '确认彻底删除'}
              </button>
            </div>
          </div>
        </div>,
        portalTarget,
      )}
    </section>
  );
}
