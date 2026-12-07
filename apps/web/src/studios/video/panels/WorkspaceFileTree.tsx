/**
 * Left Collapsible Workspace File Tree & Stocked Assets Quick Tab.
 * Supports recursive tree, search/category filter, used-on-canvas count, click-to-focus,
 * F2 inline rename, drag-to-canvas/timeline, and fsCrud-guarded create/delete/restore.
 */
import { useMemo, useRef, useState } from 'react';
import type { DragEvent } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import type {
  VideoNodeKind,
  WorkspaceFileEntry,
  WorkspaceFsOp,
} from '../../../contracts/video-studio.ts';
import { VIDEO_NODE_KIND_META } from '../../../lib/studio-options.ts';
import {
  ChevronIcon,
  FolderIcon,
  PanelLeftIcon,
  PlusIcon,
  TrashIcon,
} from '../../../shell/Icons.tsx';

export interface WorkspaceFileTreeProps {
  collapsed: boolean;
  onToggleCollapse: () => void;
  files: WorkspaceFileEntry[];
  usedCounts: Map<string, number>;
  selectedAsset?: string | null;
  fsCrudEnabled: boolean;
  onResolveStockedAudio: (entry: WorkspaceFileEntry) => Promise<string | null>;
  onSelectFile: (entry: WorkspaceFileEntry) => void;
  onOpenFile: (entry: WorkspaceFileEntry) => void;
  onPlaceOnCanvas: (entry: WorkspaceFileEntry) => void;
  onMutateFs: (op: WorkspaceFsOp) => Promise<boolean>;
}

type CategoryFilter = 'all' | '画面' | '声音' | '文稿' | '创作' | '组';

const DISABLED_CRUD_TIP = '当前未连接可写工作区，暂无法整理目录';

function dragFile(event: DragEvent, entry: WorkspaceFileEntry) {
  if (entry.dir) return;
  event.dataTransfer.setData('application/x-meridian-asset', JSON.stringify({
    asset: entry.path,
    label: entry.name,
    kind: entry.kind ?? 'file',
  }));
  event.dataTransfer.effectAllowed = 'copy';
}

function KindBadge({ kind }: { kind?: VideoNodeKind }) {
  const label =
    kind === 'composition'
      ? '成片'
      : kind === 'voice'
        ? '配音'
        : kind === 'image'
          ? '图'
          : kind === 'video'
            ? '影'
            : kind === 'audio'
              ? '音'
              : kind === 'subtitle'
                ? '幕'
                : kind === 'md' || kind === 'text'
                  ? '文'
                  : '档';
  return (
    <span
      className="vw-badge"
      style={{
        height: 18,
        padding: '0 4px',
        fontSize: 11,
        borderColor: 'var(--vw-line-1)',
        color:
          kind === 'voice' || kind === 'audio'
            ? 'var(--vw-ok-soft)'
            : kind === 'composition'
              ? 'var(--vw-sel-2)'
              : 'var(--vw-text-3)',
      }}
    >
      {label}
    </span>
  );
}

export function WorkspaceFileTree({
  collapsed,
  onToggleCollapse,
  files,
  usedCounts,
  selectedAsset,
  fsCrudEnabled,
  onResolveStockedAudio,
  onSelectFile,
  onOpenFile,
  onPlaceOnCanvas,
  onMutateFs,
}: WorkspaceFileTreeProps) {
  const [drawerTab, setDrawerTab] = useState<'media' | 'index' | 'stocked'>('media');
  const [query, setQuery] = useState('');
  const [catFilter, setCatFilter] = useState<CategoryFilter>('all');
  const [collapsedDirs, setCollapsedDirs] = useState<Set<string>>(() => new Set());
  const [renamingPath, setRenamingPath] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const [showTrash, setShowTrash] = useState(false);
  const [createMode, setCreateMode] = useState<'file' | 'folder' | null>(null);
  const [newFileName, setNewFileName] = useState('文稿/新分镜脚本.md');
  const [movingPath, setMovingPath] = useState<string | null>(null);
  const [moveTargetPath, setMoveTargetPath] = useState('');
  const [audition, setAudition] = useState<{ path: string; url?: string; message?: string } | null>(null);
  const auditionRequest = useRef(0);
  const composingRef = useRef(false);
  const hasShellNav = Boolean(useOptionalShellNavigation());

  useEscapeLayer(
    3,
    Boolean(renamingPath || createMode || movingPath),
    () => {
      if (composingRef.current) return true;
      if (renamingPath) setRenamingPath(null);
      else if (movingPath) setMovingPath(null);
      else if (createMode) setCreateMode(null);
      return true;
    },
    'inline-rename',
  );

  const activeFiles = useMemo(() => files.filter((f) => !f.trashed), [files]);
  const trashedFiles = useMemo(() => files.filter((f) => !!f.trashed), [files]);
  const stockedFiles = activeFiles.filter((entry) =>
    !entry.dir && /^assets[\\/](media|voice|templates)[\\/]/i.test(entry.path),
  );

  const auditionFile = async (entry: WorkspaceFileEntry) => {
    const request = ++auditionRequest.current;
    setAudition({ path: entry.path });
    try {
      const url = await onResolveStockedAudio(entry);
      if (auditionRequest.current === request) {
        setAudition(url ? { path: entry.path, url } : { path: entry.path, message: '暂无可试听音频' });
      }
    } catch {
      if (auditionRequest.current === request) setAudition({ path: entry.path, message: '试听加载失败' });
    }
  };

  const visibleEntries = useMemo(() => {
    const q = query.trim().toLowerCase();
    return activeFiles.filter((f) => {
      if (drawerTab === 'media' && !f.dir && f.kind && f.kind !== 'image' && f.kind !== 'video' && f.kind !== 'audio' && f.kind !== 'voice') {
        return false;
      }
      if (f.dir) return !q && catFilter === 'all';
      if (q && !f.path.toLowerCase().includes(q) && !f.name.toLowerCase().includes(q)) {
        return false;
      }
      if (catFilter === '组') {
        return f.kind === 'composition';
      }
      if (catFilter !== 'all') {
        const meta = f.kind ? VIDEO_NODE_KIND_META[f.kind] : null;
        if (!meta || meta.category !== catFilter) return false;
      }
      return true;
    });
  }, [activeFiles, catFilter, drawerTab, query]);

  const treeRows = useMemo(() => {
    const sorted = [...visibleEntries].sort((a, b) => a.path.localeCompare(b.path, 'zh-Hans-CN'));
    if (query.trim() || catFilter !== 'all') {
      return sorted.map((entry) => ({ entry, depth: 0 }));
    }
    return sorted
      .filter((entry) => {
        const parts = entry.path.split('/');
        for (let i = 1; i < parts.length; i += 1) {
          const ancestor = parts.slice(0, i).join('/');
          if (collapsedDirs.has(ancestor)) return false;
        }
        return true;
      })
      .map((entry) => ({
        entry,
        depth: Math.max(0, entry.path.split('/').length - 1),
      }));
  }, [visibleEntries, query, catFilter, collapsedDirs]);

  const toggleDir = (dirPath: string) => {
    setCollapsedDirs((prev) => {
      const next = new Set(prev);
      if (next.has(dirPath)) next.delete(dirPath);
      else next.add(dirPath);
      return next;
    });
  };

  const startRename = (entry: WorkspaceFileEntry) => {
    if (!fsCrudEnabled) return;
    setRenamingPath(entry.path);
    setRenameDraft(entry.name);
  };

  const commitRename = async (entry: WorkspaceFileEntry) => {
    const trimmed = renameDraft.trim();
    setRenamingPath(null);
    if (!trimmed || trimmed === entry.name) return;
    await onMutateFs({ op: 'rename', path: entry.path, name: trimmed });
  };

  const handleCreateSubmit = async () => {
    const trimmed = newFileName.trim();
    if (!trimmed || !createMode) return;
    const ok =
      createMode === 'folder'
        ? await onMutateFs({ op: 'mkdir', path: trimmed })
        : await onMutateFs({ op: 'create', path: trimmed, text: `# ${trimmed}\n` });
    if (ok) {
      setCreateMode(null);
    }
  };

  const handleMoveSubmit = async () => {
    if (!movingPath) return;
    const trimmed = moveTargetPath.trim();
    if (!trimmed || trimmed === movingPath) {
      setMovingPath(null);
      return;
    }
    const ok = await onMutateFs({ op: 'move', from: movingPath, to: trimmed });
    if (ok) {
      setMovingPath(null);
    }
  };

  if (collapsed) {
    return (
      <aside className="vw-drawer-left is-collapsed" aria-label="工程文件抽屉" style={{ width: 40, minWidth: 40 }}>
        <button
          type="button"
          className="vw-iconbtn"
          title="展开工程文件"
          aria-label="展开工程文件"
          aria-keyshortcuts="Shift+Backslash"
          onClick={onToggleCollapse}
        >
          <PanelLeftIcon size={16} />
        </button>
      </aside>
    );
  }

  return (
    <aside className="vw-drawer-left" aria-label="工程文件与素材抽屉">
      <div className="vw-panel-head">
        <div className="seg is-3col" role="tablist" aria-label="素材面板标签">
          <button
            type="button"
            role="tab"
            aria-selected={drawerTab === 'media'}
            className="seg-btn"
            onClick={() => setDrawerTab('media')}
          >
            媒体池
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={drawerTab === 'index'}
            className="seg-btn"
            onClick={() => setDrawerTab('index')}
          >
            索引
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={drawerTab === 'stocked'}
            className="seg-btn"
            onClick={() => setDrawerTab('stocked')}
          >
            已入库
          </button>
        </div>
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 2 }}>
          {drawerTab !== 'stocked' && (
            <>
              <button
                type="button"
                className="vw-iconbtn"
                style={{ width: 24, height: 24 }}
                disabled={!fsCrudEnabled}
                title={fsCrudEnabled ? '新建文件夹' : DISABLED_CRUD_TIP}
                aria-label="新建文件夹"
                onClick={() => {
                  setNewFileName('新建素材夹');
                  setCreateMode((m) => (m === 'folder' ? null : 'folder'));
                }}
              >
                <FolderIcon size={12} />
              </button>
              <button
                type="button"
                className="vw-iconbtn"
                style={{ width: 24, height: 24 }}
                disabled={!fsCrudEnabled}
                title={fsCrudEnabled ? '新建工程文稿' : DISABLED_CRUD_TIP}
                aria-label="新建工程文稿"
                onClick={() => {
                  setNewFileName('文稿/新分镜脚本.md');
                  setCreateMode((m) => (m === 'file' ? null : 'file'));
                }}
              >
                <PlusIcon size={12} />
              </button>
            </>
          )}
          <button
            type="button"
            className="vw-iconbtn"
            style={{ width: 24, height: 24 }}
            title="收起工程文件"
            aria-label="收起工程文件"
            aria-keyshortcuts="Shift+Backslash"
            onClick={onToggleCollapse}
          >
            <PanelLeftIcon size={13} />
          </button>
        </div>
      </div>

      {drawerTab !== 'stocked' ? (
        <>
          <div className="vw-search-bar">
            <input
              type="search"
              value={query}
              placeholder="筛选文件名或路径…"
              aria-label="筛选工程文件"
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>

          <div
            style={{
              display: 'flex',
              gap: 4,
              padding: '0 10px 6px',
              flexWrap: 'wrap',
            }}
          >
            {(['all', '画面', '声音', '文稿', '创作', '组'] as const).map((cat) => (
              <button
                key={cat}
                type="button"
                className={`vw-btn vw-btn-ghost${catFilter === cat ? ' is-active' : ''}`}
                style={{
                  minHeight: 24,
                  padding: '0 7px',
                  fontSize: 11,
                  background: catFilter === cat ? 'var(--vw-sel-weak)' : undefined,
                  color: catFilter === cat ? 'var(--vw-sel-2)' : undefined,
                }}
                onClick={() => setCatFilter(cat)}
              >
                {cat === 'all' ? '全部' : cat === '创作' ? '合成' : cat}
              </button>
            ))}
          </div>

          {createMode && fsCrudEnabled && (
            <div style={{ padding: '0 10px 8px', display: 'flex', gap: 4 }}>
              <input
                type="text"
                className="vw-input"
                style={{ flex: 1, minHeight: 24, height: 24, fontSize: 11 }}
                value={newFileName}
                placeholder={createMode === 'folder' ? '输入文件夹路径…' : '输入文稿路径…'}
                onCompositionStart={() => {
                  composingRef.current = true;
                }}
                onCompositionEnd={() => {
                  composingRef.current = false;
                }}
                onChange={(e) => setNewFileName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing || e.keyCode === 229 || composingRef.current) return;
                  if (e.key === 'Enter') void handleCreateSubmit();
                  if (!hasShellNav && e.key === 'Escape') {
                    e.stopPropagation();
                    setCreateMode(null);
                  }
                }}
              />
              <button
                type="button"
                className="vw-btn vw-btn-primary"
                style={{ height: 24, padding: '0 8px', fontSize: 11 }}
                onClick={() => void handleCreateSubmit()}
              >
                {createMode === 'folder' ? '建夹' : '新建'}
              </button>
            </div>
          )}

          {movingPath && fsCrudEnabled && (
            <div style={{ padding: '0 10px 8px', display: 'flex', flexDirection: 'column', gap: 4 }}>
              <span style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                移动 {movingPath} 至：
              </span>
              <div style={{ display: 'flex', gap: 4 }}>
                <input
                  type="text"
                  className="vw-input"
                  autoFocus
                  style={{ flex: 1, minHeight: 24, height: 24, fontSize: 11 }}
                  value={moveTargetPath}
                  onCompositionStart={() => {
                    composingRef.current = true;
                  }}
                  onCompositionEnd={() => {
                    composingRef.current = false;
                  }}
                  onChange={(e) => setMoveTargetPath(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.nativeEvent.isComposing || e.keyCode === 229 || composingRef.current) return;
                    if (e.key === 'Enter') void handleMoveSubmit();
                    if (!hasShellNav && e.key === 'Escape') {
                      e.stopPropagation();
                      setMovingPath(null);
                    }
                  }}
                />
                <button
                  type="button"
                  className="vw-btn vw-btn-primary"
                  style={{ height: 24, padding: '0 8px', fontSize: 11 }}
                  onClick={() => void handleMoveSubmit()}
                >
                  移动
                </button>
              </div>
            </div>
          )}

          <div className="vw-tree-scroll">
            {treeRows.map(({ entry, depth }) => {
              const used = usedCounts.get(entry.path) ?? 0;
              const selected = selectedAsset === entry.path;
              const dirClosed = entry.dir && collapsedDirs.has(entry.path);
              const isRenaming = renamingPath === entry.path;

              return (
                <div
                  key={entry.path}
                  className={`vw-tree-row${selected ? ' is-selected' : ''}`}
                  style={{ paddingLeft: 8 + depth * 14 }}
                  draggable={!entry.dir}
                  tabIndex={0}
                  title={entry.path}
                  onDragStart={(e) => dragFile(e, entry)}
                  onClick={() => {
                    if (entry.dir) {
                      toggleDir(entry.path);
                    } else {
                      onSelectFile(entry);
                    }
                  }}
                  onDoubleClick={() => {
                    if (!entry.dir) onOpenFile(entry);
                  }}
                  onKeyDown={(e) => {
                    if (e.nativeEvent.isComposing || e.keyCode === 229 || composingRef.current) return;
                    if (e.target !== e.currentTarget) return;
                    if (e.key === 'F2' && !entry.dir) {
                      e.preventDefault();
                      startRename(entry);
                    } else if (e.key === 'Enter') {
                      if (entry.dir) toggleDir(entry.path);
                      else onOpenFile(entry);
                    }
                  }}
                >
                  {entry.dir ? (
                    <>
                      <span className={`vw-tree-chev${dirClosed ? '' : ' is-open'}`}>
                        <ChevronIcon size={10} />
                      </span>
                      <FolderIcon size={12} />
                    </>
                  ) : (
                    <KindBadge kind={entry.kind} />
                  )}

                  {isRenaming ? (
                    <input
                      type="text"
                      className="vw-input"
                      aria-label="重命名文件"
                      autoFocus
                      style={{ flex: 1, minHeight: 24, height: 24, fontSize: 11, padding: '0 4px' }}
                      value={renameDraft}
                      onCompositionStart={() => {
                        composingRef.current = true;
                      }}
                      onCompositionEnd={() => {
                        composingRef.current = false;
                      }}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onBlur={() => {
                        if (!composingRef.current) void commitRename(entry);
                      }}
                      onKeyDown={(e) => {
                        if (e.nativeEvent.isComposing || e.keyCode === 229 || composingRef.current) {
                          return;
                        }
                        if (e.key === 'Enter') {
                          e.stopPropagation();
                          void commitRename(entry);
                        } else if (!hasShellNav && e.key === 'Escape') {
                          e.stopPropagation();
                          setRenamingPath(null);
                        }
                      }}
                    />
                  ) : (
                    <span className="vw-tree-row-name">{entry.name}</span>
                  )}

                  {!entry.dir && used > 0 && (
                    <span className="vw-tree-used-count" title={`已在画布使用 ${used} 次`}>
                      ×{used}
                    </span>
                  )}

                  {!entry.dir && (
                    <span className="vw-tree-acts" onClick={(e) => e.stopPropagation()}>
                      <button
                        type="button"
                        className="vw-btn vw-btn-ghost"
                        style={{ minWidth: 24, minHeight: 24, height: 24, padding: '0 6px', fontSize: 11 }}
                        title="放入画布"
                        onClick={() => onPlaceOnCanvas(entry)}
                      >
                        入画布
                      </button>
                      <button
                        type="button"
                        className="vw-btn vw-btn-ghost"
                        style={{ minWidth: 24, minHeight: 24, height: 24, padding: '0 6px', fontSize: 11 }}
                        disabled={!fsCrudEnabled}
                        title={fsCrudEnabled ? '移动文件到其他目录' : DISABLED_CRUD_TIP}
                        onClick={() => {
                          setMovingPath(entry.path);
                          setMoveTargetPath(entry.path);
                        }}
                      >
                        移动
                      </button>
                      <button
                        type="button"
                        className="vw-iconbtn"
                        style={{ minWidth: 24, minHeight: 24, width: 24, height: 24 }}
                        disabled={!fsCrudEnabled}
                        title={fsCrudEnabled ? '移入回收站' : DISABLED_CRUD_TIP}
                        aria-label="移入回收站"
                        onClick={() => void onMutateFs({ op: 'remove', path: entry.path })}
                      >
                        <TrashIcon size={11} />
                      </button>
                    </span>
                  )}
                </div>
              );
            })}

            {treeRows.length === 0 && (
              <div style={{ padding: '20px 12px', textAlign: 'center', color: 'var(--vw-text-3)', fontSize: 12 }}>
                当前筛选下暂无文件
              </div>
            )}

            {trashedFiles.length > 0 && (
              <div style={{ marginTop: 10, borderTop: '1px solid var(--vw-line-1)', paddingTop: 6 }}>
                <button
                  type="button"
                  className="vw-tree-group-head"
                  style={{ width: '100%', cursor: 'pointer' }}
                  onClick={() => setShowTrash((v) => !v)}
                >
                  <span>回收站（{trashedFiles.length}）</span>
                  <span>{showTrash ? '收起' : '查看'}</span>
                </button>
                {showTrash &&
                  trashedFiles.map((f) => (
                    <div key={f.path} className="vw-tree-row" style={{ opacity: 0.72 }}>
                      <span className="vw-tree-row-name">{f.name}</span>
                      <button
                        type="button"
                        className="vw-btn vw-btn-ghost"
                        style={{ minWidth: 24, minHeight: 24, height: 24, padding: '0 6px', fontSize: 11 }}
                        disabled={!fsCrudEnabled}
                        title={fsCrudEnabled ? '恢复到原目录' : DISABLED_CRUD_TIP}
                        onClick={() => void onMutateFs({ op: 'restore', path: f.path })}
                      >
                        还原
                      </button>
                    </div>
                  ))}
              </div>
            )}
          </div>

          <div className="vw-tree-foot">
            <span>{activeFiles.filter((f) => !f.dir).length} 项素材</span>
            <span title={fsCrudEnabled ? '双击文件打开编辑，拖拽可放入画布' : DISABLED_CRUD_TIP}>
              {fsCrudEnabled ? '可整理' : '只读目录'}
            </span>
          </div>
        </>
      ) : (
        <div className="vw-tree-scroll" style={{ padding: 10, display: 'flex', flexDirection: 'column', gap: 8 }}>
          {stockedFiles.length === 0 && <p className="dim">在片库选择「用到项目」，即可在这里复用素材。</p>}
          {stockedFiles.map((entry) => (
            <div
              key={entry.path}
              draggable
              onDragStart={(event) => dragFile(event, entry)}
              style={{
                padding: '8px 10px',
                borderRadius: 'var(--vw-r)',
                border: '1px solid var(--vw-line)',
                background: 'var(--vw-card)',
                display: 'flex',
                flexDirection: 'column',
                gap: 4,
              }}
            >
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 6 }}>
                <strong className="ellipsis" style={{ fontSize: 12, fontWeight: 500 }}>{entry.name}</strong>
                <KindBadge kind={entry.kind} />
              </div>
              <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
                <button type="button" className="vw-btn" onClick={() => onPlaceOnCanvas(entry)}>
                  放入画布
                </button>
                {(entry.kind === 'voice' || entry.kind === 'audio') && (
                  <button type="button" className="vw-btn" onClick={() => void auditionFile(entry)}>试听</button>
                )}
              </div>
              {audition?.path === entry.path && (
                audition.url
                  ? <audio controls autoPlay src={audition.url} style={{ width: '100%' }} />
                  : <small role="status">{audition.message ?? '正在加载试听…'}</small>
              )}
            </div>
          ))}
        </div>
      )}
    </aside>
  );
}
