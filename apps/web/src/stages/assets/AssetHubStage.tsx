import { createPortal } from 'react-dom';
import { BackArrowIcon, CloseIcon } from '../../shell/Icons.tsx';
import { getOrCreateDarkroomPortalRoot } from '../../shell/shellTelemetryHelpers.ts';
import { AssetForm } from './AssetForm.tsx';
import { AssetCover, AssetDetail } from './AssetDetail.tsx';
import { assetKindKeys, getAssetKind } from './assetFields.ts';
import { createEmptyTrashSnapshot } from './assetTrashBatch.ts';
import {
  tabs,
  projectKinds,
  useAssetCatalog,
  type AssetHubStageProps,
} from './useAssetCatalog.ts';
import './assets.css';
export type { AssetHubStageProps } from './useAssetCatalog.ts';
export function AssetHubStage(props: AssetHubStageProps) {
  const {videoProjects} = props;
  const {
    copy,
    tab,
    query,
    setQuery,
    selectedId,
    setSelectedId,
    creating,
    setCreating,
    editing,
    setEditing,
    loading,
    busy,
    setReload,
    loadError,
    message,
    emptyTrashModal,
    setEmptyTrashModal,
    confirmPermanentDelete,
    setConfirmPermanentDelete,
    permanentDeleteError,
    setPermanentDeleteError,
    cardMenu,
    setCardMenu,
    permDialogRef,
    inTrash,
    needle,
    isFiltered,
    visible,
    selected,
    gridScrollRef,
    handleBackToGrid,
    selectTab,
    save,
    changeTrash,
    requestPermanentDelete,
    confirmSinglePermanentDelete,
    restoreAllTrash,
    emptyTrash,
    apply,
  } = useAssetCatalog(props);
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
          aria-label={copy('asset.AssetCategories')}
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
              {copy(label)}
            </button>
          ))}
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, whiteSpace: 'nowrap' }}>
          <input
            type="search"
            className="dk-input"
            aria-label={copy('asset.SearchAssets')}
            placeholder={copy('asset.SearchAssets')}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
          {inTrash && visible.length > 0 && (
            <div className="action-row">
              <button type="button" className="btn-xs" disabled={busy} onClick={() => void restoreAllTrash()}>
                {copy('asset.RestoreAll')}{visible.length})
              </button>
              <button
                type="button"
                className="btn-danger"
                disabled={busy}
                aria-label={
                  isFiltered
                    ? copy('asset.DeleteFilteredItems0', visible.length)
                    : copy('asset.EmptyTrash0', visible.length)
                }
                onClick={() => setEmptyTrashModal(createEmptyTrashSnapshot(visible, { isFiltered }))}
              >
                {isFiltered ? copy('asset.DeleteFilteredItems0Filtered', visible.length) : copy('asset.EmptyTrash')}
              </button>
            </div>
          )}
          {!inTrash && (
            <button type="button" className="btn-ink" disabled={busy || loading || !!loadError} onClick={() => {
              setCreating((current) => !current);
              setSelectedId(null);
              setEditing(false);
            }}>
              {copy('asset.AddAsset')}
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
          {loading ? <p className="dim" role="status">{copy('asset.LoadingAssets')}</p> : loadError ? (
            <div className="error-banner" role="alert">
              <span>{loadError}</span>
              <button type="button" className="btn-xs" onClick={() => setReload((n) => n + 1)}>{copy('asset.Retry')}</button>
            </div>
          ) : visible.length === 0 ? (
            <div className="all-clear-line">
              <span className="dim">{needle ? copy('asset.NoMatchingAssets') : inTrash ? copy('asset.TrashIsEmpty') : copy('asset.NoAssetsInThisCategory')}</span>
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
                  {copy('asset.AddFirstAsset')}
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
                    <small className="dim">{copy(assetKindKeys[kind])} · {asset.pack}</small>
                  </span>
                </button>
              );
            })}
          </div>
        </div>
        {selected && (
          <aside
            className="asset-hub-drawer asset-detail-drawer"
            aria-label={copy('asset.AssetDetails')}
          >
            <div className="asset-detail-head">
              <button
                type="button"
                className="btn-ghost is-compact asset-detail-back"
                aria-label={copy('asset.ReturnToAssetList')}
                disabled={busy}
                onClick={handleBackToGrid}
              >
                <BackArrowIcon size={12} />
                <span>{copy('asset.BackToList')}</span>
              </button>
              <strong className="ellipsis asset-detail-title">{selected.title}</strong>
              <button
                type="button"
                className="icon-btn asset-detail-close"
                aria-label={copy('asset.CloseAssetDetails')}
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
            {copy('asset.ViewDetails')}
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
              {copy('asset.EditAsset')}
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
            {cardMenu.asset.trashed ? copy('asset.RestoreAsset') : copy('asset.MoveToTrash')}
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
              {copy('asset.PermanentlyDelete')}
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
                {emptyTrashModal.isFiltered ? copy('asset.DeleteFilteredItems') : copy('asset.EmptyTrashFiltered')}
              </strong>
              <button
                type="button"
                className="icon-btn"
                aria-label={copy('asset.CloseConfirmation')}
                disabled={busy}
                onClick={() => setEmptyTrashModal(null)}
              >
                <CloseIcon />
              </button>
            </div>
            <p className="dim" style={{ margin: '10px 0 6px', fontSize: 13 }}>
              {emptyTrashModal.isFiltered ? (
                <>
                  {copy('asset.PermanentlyDeleteFiltered')} <strong style={{ color: 'var(--fg)' }}>{emptyTrashModal.count}</strong> {copy('asset.matchingAssetsFromTheTrash')}
                </>
              ) : (
                <>
                  {copy('asset.PermanentlyDeleteFiltered')} <strong style={{ color: 'var(--fg)' }}>{emptyTrashModal.count}</strong> {copy('asset.assetsFromTheTrash')}
                </>
              )}
            </p>
            <p className="dim" style={{ margin: '0 0 8px', fontSize: 12 }}>
              {copy('asset.TheSelectionIsLockedTheFollowing')} {emptyTrashModal.count} {copy('asset.itemsWillBePermanentlyDeleted')}
            </p>
            <ul className="asset-trash-confirm-list" aria-label={copy('asset.AssetsToDelete')}>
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
                {copy('asset.Cancel')}
              </button>
              <button
                type="button"
                className="btn-danger"
                disabled={busy || emptyTrashModal.count === 0}
                onClick={() => void emptyTrash()}
              >
                {busy
                  ? copy('asset.Deleting')
                  : emptyTrashModal.failedIds.length > 0
                    ? copy('asset.RetryFailedItems0', emptyTrashModal.count)
                    : copy('asset.PermanentlyDelete0', emptyTrashModal.count)}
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
              <strong id="asset-perm-del-title">{copy('asset.PermanentlyDeleteAsset')}</strong>
              <button
                type="button"
                className="icon-btn"
                aria-label={copy('asset.CloseConfirmation')}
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
              {copy('asset.PermanentlyDeleteAssetFiltered')}<strong style={{ color: 'var(--fg)' }}>{confirmPermanentDelete.title}</strong>」。
            </p>
            <p className="dim" style={{ margin: '0 0 12px', fontSize: 12 }}>
              {copy('asset.ThisRemovesTheAssetFromTheLibraryAndLocalIndexProjectCopiesAreKept')}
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
                {copy('asset.Cancel')}
              </button>
              <button
                type="button"
                className="btn-danger"
                disabled={busy}
                onClick={() => void confirmSinglePermanentDelete()}
              >
                {busy ? copy('asset.DeletingFiltered') : copy('asset.ConfirmDeletion')}
              </button>
            </div>
          </div>
        </div>,
        portalTarget,
      )}
    </section>
  );
}
