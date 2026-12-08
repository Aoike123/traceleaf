import { useUiCopy } from '../../lib/useUiCopy.ts';
import { useEffect, useRef, useState } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
  usePortalModalInert,
} from '../../app/contexts/ShellNavigationContext.tsx';
import type { VideoProjectEntry } from '../../contracts/os.ts';
import {
  applyAssetToProject,
  listGlobalAssets,
  restoreGlobalAsset,
  trashGlobalAsset,
  upsertGlobalAsset,
  type GlobalAssetRecord,
  type UpsertGlobalAssetRequest,
} from '../../lib/bridge/platform.ts';
import { getAssetKind } from './assetFields.ts';
import { executeLockedBatchTrashDelete, type EmptyTrashSnapshot } from './assetTrashBatch.ts';
export interface AssetHubStageProps {
  videoProjects: VideoProjectEntry[];
  onApplyToProject?: (assetId: string, workspaceId: string) => Promise<void> | void;
}

export const tabs = [
  ['all', "asset.All"],
  ['picture', "asset.Pictures"],
  ['shot', "asset.Shots"],
  ['voice', "asset.Voices"],
  ['template', "asset.Templates"],
  ['trash', "asset.Trash"],
] as const;

type Tab = (typeof tabs)[number][0];

export const projectKinds = {
  picture: 'image',
  shot: 'video',
  audio: 'audio',
  voice: 'voice',
  template: 'composition',
} as const;

export function useAssetCatalog({ videoProjects, onApplyToProject }: AssetHubStageProps) {
  const copy = useUiCopy();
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
      setMessage({ text: request.id ? copy('asset.AssetUpdated') : copy('asset.AssetAdded') });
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
      setMessage({ text: permanent ? copy('asset.AssetPermanentlyDeleted') : wasTrashed ? copy('asset.AssetRestored') : copy('asset.AssetMovedToTrash') });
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
      const results = await Promise.allSettled(visible.map(item => restoreGlobalAsset(item.id)));
      const restored = new Set(visible.filter((_, index) => results[index].status === 'fulfilled').map(item => item.id));
      const errors = results.flatMap(result => result.status === 'rejected' ? [String(result.reason)] : []);
      setRecords(current => current.filter(item => !restored.has(item.id)));
      setSelectedId(current => current && restored.has(current) ? null : current);
      setMessage({ text: [copy('asset.Restored0Assets', restored.size), ...errors].join(' · '), error: errors.length > 0 });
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
      await applyAssetToProject(asset.id, workspaceId);
      applied = true;
      await onApplyToProject?.(asset.id, workspaceId);
      setMessage({ text: copy('asset.AssetAppliedToProject') });
    } catch (error) {
      setMessage({ text: applied ? copy('asset.AssetAppliedRefreshFailed0', String(error)) : String(error), error: true });
    } finally {
      setBusy(false);
    }
  }

  return {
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
  };
}
