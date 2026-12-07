/**
 * Left Navigation Rail: 4-group, 7-entry global navigation
 * (`总览` · 视频项目 · 代码项目 · `片库`/`做法库` · `分工与策略`/`引擎与模型`/`偏好设置`),
 * inline quick-creation, and 48px compact toggle.
 */
import { useEffect, useMemo, useState } from 'react';
import {
  CONFIG_NAV_SPACES,
  LIBRARY_NAV_SPACES,
  PRIMARY_NAV_SPACES,
  SPACE_REGISTRY,
} from '../app/spaces.ts';
import { useOptionalWorkbench } from '../app/WorkbenchContext.tsx';
import type {
  CodeProjectGroup,
  SpaceId,
  ThreadRecord,
  VideoProjectEntry,
} from '../contracts/os.ts';
import { t, type Locale } from '../lib/i18n.ts';
import {
  ChevronIcon,
  ClapperIcon,
  EngineIcon,
  FolderIcon,
  InboxIcon,
  LibraryIcon,
  MatrixIcon,
  PanelLeftIcon,
  PlayFrameIcon,
  PlusIcon,
  SettingsIcon,
  WorkshopIcon,
} from './Icons.tsx';

export interface LeftRailProps {
  lang: Locale;
  activeSpace: SpaceId;
  activeWorktreeId: string | null;
  activeVideoProjectId: string;
  videoProjects: VideoProjectEntry[];
  codeProjects: CodeProjectGroup[];
  compact: boolean;
  expandedProjectIds: string[];
  pendingCount: number;
  onSelectSpace: (space: SpaceId) => void;
  onSelectWorktree: (worktreeId: string, space: SpaceId) => void;
  onSelectVideoProject: (project: VideoProjectEntry) => void;
  onToggleProject: (projectId: string) => void;
  onToggleCompact: () => void;
  onCreateVideoProject: (title: string) => void;
  onCreateWorktree: (name: string) => void;
  threads?: ThreadRecord[];
  activeThreadId?: string | null;
  onSelectThread?: (threadId: string, space: SpaceId) => void;
}

function navIcon(space: SpaceId) {
  switch (space) {
    case 'ceo':
      return <InboxIcon />;
    case 'assets':
      return <LibraryIcon />;
    case 'workshop':
      return <WorkshopIcon />;
    case 'strategy':
      return <MatrixIcon />;
    case 'engines':
      return <EngineIcon />;
    case 'settings':
      return <SettingsIcon />;
    case 'video':
      return <PlayFrameIcon />;
    case 'code':
    default:
      return <FolderIcon />;
  }
}

function worktreeStatusDot(status: CodeProjectGroup['worktrees'][number]['status']) {
  if (status === 'running') return <span className="ring-pulse" aria-hidden="true" />;
  if (status === 'review') return <span className="sdot is-warn" aria-hidden="true" />;
  if (status === 'merged') return <span className="sdot is-ok" aria-hidden="true" />;
  return <span className="sdot is-idle" aria-hidden="true" />;
}

export function LeftRail({
  lang,
  activeSpace,
  activeWorktreeId,
  activeVideoProjectId,
  videoProjects,
  codeProjects,
  compact,
  expandedProjectIds,
  pendingCount,
  onSelectSpace,
  onSelectWorktree,
  onSelectVideoProject,
  onToggleProject,
  onToggleCompact,
  onCreateVideoProject,
  onCreateWorktree,
  threads: threadsProp,
  activeThreadId: activeThreadIdProp,
  onSelectThread: onSelectThreadProp,
}: LeftRailProps) {
  const wb = useOptionalWorkbench();
  const threads = threadsProp ?? wb?.threads ?? [];
  const branchLeavesByThread = wb?.branchLeavesByThread;
  const activeThreadId = activeThreadIdProp ?? wb?.activeThreadId ?? null;
  const onSelectThread = onSelectThreadProp ?? wb?.selectThread;
  const forkedThreads = useMemo(
    () => threads.filter((th) => !th.archived && Boolean(th.parent_thread_id)),
    [threads],
  );
  const expandedSet = useMemo(() => new Set(expandedProjectIds), [expandedProjectIds]);
  const [creatingKind, setCreatingKind] = useState<'video' | 'code' | null>(null);
  const [draftName, setDraftName] = useState('');
  const [railMenu, setRailMenu] = useState<{
    x: number;
    y: number;
    items: Array<{ label: string; action: () => void }>;
  } | null>(null);

  useEffect(() => {
    if (!railMenu) return;
    const close = () => setRailMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setRailMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [railMenu]);

  const submitCreate = () => {
    const trimmed = draftName.trim();
    if (!trimmed) {
      setCreatingKind(null);
      return;
    }
    if (creatingKind === 'video') onCreateVideoProject(trimmed);
    else if (creatingKind === 'code') onCreateWorktree(trimmed);
    setDraftName('');
    setCreatingKind(null);
  };

  const renderSpaceButton = (spaceId: SpaceId) => {
    const meta = SPACE_REGISTRY[spaceId];
    const label = t(lang, meta.navKey);
    return (
      <button
        key={spaceId}
        type="button"
        className={`nav-item ${activeSpace === spaceId ? 'is-active' : ''}`}
        onClick={() => onSelectSpace(spaceId)}
        title={label}
        aria-label={compact ? label : undefined}
        aria-current={activeSpace === spaceId ? 'page' : undefined}
      >
        {navIcon(spaceId)}
        <span className="nav-lbl ellipsis">{label}</span>
        {spaceId === 'ceo' && pendingCount > 0 && (
          <span className="nav-meta num">{pendingCount}</span>
        )}
      </button>
    );
  };

  return (
    <aside className={`left-rail ${compact ? 'is-rail-compact' : ''}`} aria-label="主导航">
      <div className="left-scroll">
        {/* Group 1: Command (`总览`) */}
        <div>
          {PRIMARY_NAV_SPACES.map(renderSpaceButton)}
        </div>

        {/* Group 2: Video Projects */}
        <div>
          <div className="left-sec-head">
            <span className="left-sec-label">{t(lang, 'rail.videoProjects')}</span>
            <button
              type="button"
              className="left-plus-btn"
              title={t(lang, 'rail.newVideo')}
              aria-label={t(lang, 'rail.newVideo')}
              aria-expanded={creatingKind === 'video'}
              onClick={() => {
                setDraftName('');
                setCreatingKind((prev) => (prev === 'video' ? null : 'video'));
              }}
            >
              <PlusIcon />
            </button>
          </div>
          {creatingKind === 'video' && (
            <div className="rail-inline-create">
              <input
                autoFocus
                value={draftName}
                placeholder={t(lang, 'rail.videoPlaceholder')}
                onChange={(e) => setDraftName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    submitCreate();
                  } else if (e.key === 'Escape') {
                    setCreatingKind(null);
                  }
                }}
              />
            </div>
          )}
          {videoProjects.map((project) => (
            <button
              key={project.id}
              type="button"
              className={`nav-item ${
                activeSpace === 'video' && activeVideoProjectId === project.id ? 'is-active' : ''
              }`}
              onClick={() => onSelectVideoProject(project)}
              onContextMenu={(e) => {
                e.preventDefault();
                setRailMenu({
                  x: e.clientX,
                  y: e.clientY,
                  items: [
                    {
                      label: '打开视频工作台',
                      action: () => onSelectVideoProject(project),
                    },
                    {
                      label: '新建视频项目…',
                      action: () => {
                        setDraftName('');
                        setCreatingKind('video');
                      },
                    },
                  ],
                });
              }}
              title={`${project.label}（进入 D65 画布）`}
              aria-label={compact ? project.label : undefined}
            >
              {project.id === 'ai-brief-main' ? <ClapperIcon /> : <PlayFrameIcon />}
              <span className="nav-lbl ellipsis">{project.label}</span>
              {project.pulsing && (
                <span className="ring-pulse project-run-dot" aria-hidden="true" />
              )}
            </button>
          ))}
        </div>

        {/* Group 3: Code Projects & Worktrees */}
        <div>
          <div className="left-sec-head">
            <span className="left-sec-label">{t(lang, 'rail.codeProjects')}</span>
            <button
              type="button"
              className="left-plus-btn"
              title={t(lang, 'rail.newWorktree')}
              aria-label={t(lang, 'rail.newWorktree')}
              aria-expanded={creatingKind === 'code'}
              onClick={() => {
                setDraftName('');
                setCreatingKind((prev) => (prev === 'code' ? null : 'code'));
              }}
            >
              <PlusIcon />
            </button>
          </div>
          {creatingKind === 'code' && (
            <div className="rail-inline-create">
              <input
                autoFocus
                value={draftName}
                placeholder={t(lang, 'rail.worktreePlaceholder')}
                onChange={(e) => setDraftName(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    submitCreate();
                  } else if (e.key === 'Escape') {
                    setCreatingKind(null);
                  }
                }}
              />
            </div>
          )}
          {codeProjects.map((group) => {
            const expanded = expandedSet.has(group.id);
            return (
              <div className="project-group" key={group.id}>
                <button
                  type="button"
                  className={`project-group-head ${expanded ? 'is-active' : ''}`}
                  aria-expanded={expanded}
                  onClick={() => onToggleProject(group.id)}
                  title={group.label}
                >
                  <ChevronIcon size={11} className="chev" />
                  <FolderIcon />
                  <span className="nav-lbl ellipsis">{group.label}</span>
                  <span className="nav-meta num">{group.count}</span>
                </button>

                {expanded && (
                  <div className="project-group-body">
                    {group.worktrees.map((wt) => {
                      const active = activeSpace === 'code' && activeWorktreeId === wt.id;
                      const linkedThread = threads.find(
                        (th) =>
                          !th.archived &&
                          th.studio_id === 'code' &&
                          (th.isolation_ref === wt.id || th.id === wt.id),
                      );
                      const hasForks =
                        Boolean(linkedThread?.parent_thread_id) ||
                        (linkedThread && (branchLeavesByThread?.[linkedThread.id]?.length ?? 0) > 1);
                      return (
                        <button
                          key={wt.id}
                          type="button"
                          className={`wt-row ${active ? 'is-active' : ''}`}
                          onClick={() => onSelectWorktree(wt.id, wt.space)}
                          onContextMenu={(e) => {
                            e.preventDefault();
                            setRailMenu({
                              x: e.clientX,
                              y: e.clientY,
                              items: [
                                {
                                  label: `打开 ${wt.label}`,
                                  action: () => onSelectWorktree(wt.id, wt.space),
                                },
                                {
                                  label: '新建分支工作区…',
                                  action: () => {
                                    setDraftName('');
                                    setCreatingKind('code');
                                  },
                                },
                              ],
                            });
                          }}
                          title={wt.branch ? `${wt.label} · ${wt.branch}` : wt.label}
                        >
                          {worktreeStatusDot(wt.status)}
                          <span className="ellipsis" style={{ flex: 1 }}>
                            {wt.label}
                          </span>
                          {hasForks && (
                            <span className="attribution-pill" style={{ flex: 'none' }}>
                              {t(lang, 'rail.forkBranch')}
                            </span>
                          )}
                          <span className="wt-stat">
                            {wt.additions != null && wt.deletions != null ? (
                              <>
                                <span className="add">+{wt.additions}</span>{' '}
                                <span className="del">-{wt.deletions}</span>
                              </>
                            ) : (
                              wt.stat
                            )}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })}
          {forkedThreads
            .filter(
              (th) =>
                th.studio_id === 'code' &&
                !codeProjects.some((g) =>
                  g.worktrees.some((wt) => wt.id === th.id || wt.id === th.isolation_ref),
                ),
            )
            .map((th) => (
              <button
                key={th.id}
                type="button"
                className={`wt-row ${
                  activeSpace === 'code' && activeThreadId === th.id ? 'is-active' : ''
                }`}
                onClick={() => onSelectThread?.(th.id, 'code')}
                title={`${th.title}（${t(lang, 'rail.forkBranch')}）`}
              >
                <span
                  className={`sdot ${th.status === 'running' ? 'is-ok' : 'is-warn'}`}
                  aria-hidden="true"
                />
                <span className="ellipsis" style={{ flex: 1 }}>
                  {th.title}
                </span>
                <span className="wt-stat">{t(lang, 'rail.forkBranch')}</span>
              </button>
            ))}
        </div>

        {/* Group 4: Cross-project Libraries (`片库`, `做法库`) */}
        <div>
          <div className="left-sec-head">
            <span className="left-sec-label">{t(lang, 'rail.libraries')}</span>
          </div>
          {LIBRARY_NAV_SPACES.map(renderSpaceButton)}
        </div>
      </div>

      {/* Footer: Machine Config (`分工与策略`, `引擎与模型`, `偏好设置`) + compact toggle */}
      <div className="left-foot">
        <div className="left-foot-row">
          <div className="left-foot-nav" style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
            {CONFIG_NAV_SPACES.map(renderSpaceButton)}
          </div>
        </div>
        <div className="left-foot-row" style={{ justifyContent: compact ? 'center' : 'flex-end' }}>
          <button
            type="button"
            className="tb-icon-btn"
            onClick={onToggleCompact}
            title={t(lang, 'rail.toggleCompact')}
            aria-label={t(lang, 'rail.toggleCompact')}
          >
            <PanelLeftIcon />
          </button>
        </div>
      </div>
      {railMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{ left: Math.min(railMenu.x, window.innerWidth - 190), top: Math.min(railMenu.y, window.innerHeight - 100) }}
          onClick={(e) => e.stopPropagation()}
        >
          {railMenu.items.map((item) => (
            <button
              key={item.label}
              type="button"
              role="menuitem"
              className="vw-context-menu-item"
              onClick={() => {
                setRailMenu(null);
                item.action();
              }}
            >
              {item.label}
            </button>
          ))}
        </div>
      )}
    </aside>
  );
}
