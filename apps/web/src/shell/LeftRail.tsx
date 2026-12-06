import { useMemo } from 'react';
import type {
  CodeProjectGroup,
  LeftRailFixture,
  SpaceId,
  VideoProjectEntry,
} from '../lib/workspace-fixtures.ts';
import {
  ChevronIcon,
  ClapperIcon,
  EngineIcon,
  FolderIcon,
  GlobeIcon,
  InboxIcon,
  MatrixIcon,
  PanelLeftIcon,
  PlayFrameIcon,
  PlusIcon,
  SettingsIcon,
  TrashIcon,
} from './Icons.tsx';

export interface LeftRailProps {
  fixture: LeftRailFixture;
  activeSpace: SpaceId;
  activeWorktreeId: string | null;
  activeVideoProjectId: string;
  compact: boolean;
  expandedProjectIds: string[];
  cacheBytes: number;
  pendingCount: number;
  onSelectSpace: (space: SpaceId) => void;
  onSelectWorktree: (worktreeId: string, space: SpaceId) => void;
  onSelectVideoProject: (project: VideoProjectEntry) => void;
  onToggleProject: (projectId: string) => void;
  onToggleCompact: () => void;
  onNewVideoProject: () => void;
  onNewWorktree: () => void;
}

function navIcon(space: SpaceId) {
  switch (space) {
    case 'ceo':
      return <InboxIcon />;
    case 'browser':
      return <GlobeIcon />;
    case 'roles':
      return <MatrixIcon />;
    case 'engines':
      return <EngineIcon />;
    case 'settings':
      return <SettingsIcon />;
    case 'video':
      return <PlayFrameIcon />;
    case 'code':
      return <FolderIcon />;
    default:
      return <TrashIcon />;
  }
}

function worktreeStatusDot(status: CodeProjectGroup['worktrees'][number]['status']) {
  if (status === 'running') return <span className="ring-pulse" aria-hidden="true" />;
  if (status === 'review') return <span className="sdot is-warn" aria-hidden="true" />;
  if (status === 'merged') return <span className="sdot is-ok" aria-hidden="true" />;
  return <span className="sdot is-idle" aria-hidden="true" />;
}

export function LeftRail({
  fixture,
  activeSpace,
  activeWorktreeId,
  activeVideoProjectId,
  compact,
  expandedProjectIds,
  cacheBytes,
  pendingCount,
  onSelectSpace,
  onSelectWorktree,
  onSelectVideoProject,
  onToggleProject,
  onToggleCompact,
  onNewVideoProject,
  onNewWorktree,
}: LeftRailProps) {
  const expandedSet = useMemo(() => new Set(expandedProjectIds), [expandedProjectIds]);

  return (
    <aside className={`left-rail ${compact ? 'is-rail-compact' : ''}`} aria-label="公司导航">
      <div className="left-scroll">
        {/* Top nav */}
        <div>
          {fixture.topNav.map((entry) => (
            <button
              key={entry.space}
              type="button"
              className={`nav-item ${activeSpace === entry.space ? 'is-active' : ''}`}
              onClick={() => onSelectSpace(entry.space)}
              title={entry.label}
              aria-label={entry.label}
              aria-current={activeSpace === entry.space ? 'page' : undefined}
            >
              {navIcon(entry.space)}
              <span className="nav-lbl ellipsis">{entry.label}</span>
              {entry.badge.kind === 'count' && (
                <span className="nav-meta num">{pendingCount}</span>
              )}
              {entry.badge.kind === 'dot' && (
                <span className="nav-meta">
                  <span className={`sdot is-${entry.badge.dot ?? 'warn'}`} aria-hidden="true" />
                </span>
              )}
            </button>
          ))}
        </div>

        {/* 视频生产 — flat clickable project entries, zero orphaned indented child rows */}
        <div>
          <div className="left-sec-head">
            <span className="left-sec-label">视频生产</span>
            <button
              type="button"
              className="left-plus-btn"
              title="新建视频项目"
              aria-label="新建视频项目"
              onClick={onNewVideoProject}
            >
              <PlusIcon />
            </button>
          </div>
          {fixture.videoProjects.map((project) => (
            <button
              key={project.id}
              type="button"
              className={`nav-item ${
                activeSpace === 'video' && activeVideoProjectId === project.id ? 'is-active' : ''
              }`}
              onClick={() => onSelectVideoProject(project)}
              title={`${project.label}（点击进入 D65 画布并自动收拢左栏）`}
            >
              {project.id === 'ai-brief-main' ? <ClapperIcon /> : <PlayFrameIcon />}
              <span className="nav-lbl ellipsis">{project.label}</span>
              {project.pulsing && <span className="ring-pulse project-run-dot" aria-hidden="true" />}
            </button>
          ))}
        </div>

        {/* 代码开发 — explicit agy-hub run-tree collapsible project folders */}
        <div>
          <div className="left-sec-head">
            <span className="left-sec-label">代码开发</span>
            <button
              type="button"
              className="left-plus-btn"
              title="新建 Worktree"
              aria-label="新建 Worktree"
              onClick={onNewWorktree}
            >
              <PlusIcon />
            </button>
          </div>

          {fixture.codeProjects.map((group) => {
            const expanded = expandedSet.has(group.id);
            return (
              <div className="project-group" key={group.id}>
                <button
                  type="button"
                  className="project-group-head"
                  aria-expanded={expanded}
                  onClick={() => onToggleProject(group.id)}
                  title={group.label}
                >
                  <ChevronIcon />
                  <span style={{ color: 'var(--dim)', display: 'inline-flex' }}>
                    <FolderIcon />
                  </span>
                  <span className="ellipsis nav-lbl" style={{ flex: 1 }}>
                    {group.label}
                  </span>
                  <span className="nav-meta num">{group.count}</span>
                </button>
                <div className="project-group-body" hidden={!expanded}>
                  {group.worktrees.map((wt) => (
                    <button
                      key={wt.id}
                      type="button"
                      className={`wt-row ${activeWorktreeId === wt.id ? 'is-active' : ''}`}
                      onClick={() => onSelectWorktree(wt.id, wt.space)}
                      title={wt.label}
                    >
                      {worktreeStatusDot(wt.status)}
                      <span className="ellipsis" style={{ flex: 1 }}>
                        {wt.label}
                      </span>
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
                  ))}
                </div>
              </div>
            );
          })}
        </div>
      </div>

      <div className="left-foot">
        <button
          type="button"
          className={`nav-item left-foot-nav ${activeSpace === 'cleanup' ? 'is-active' : ''}`}
          onClick={() => onSelectSpace('cleanup')}
          title="清理与缓存"
        >
          <TrashIcon />
          <span className="nav-lbl ellipsis">清理与缓存</span>
          <span className="nav-meta num">{cacheBytes} MB</span>
        </button>
        <button
          type="button"
          className="tb-icon-btn"
          onClick={onToggleCompact}
          title="展开 / 收拢左栏"
          aria-label="展开或收拢左栏"
        >
          <PanelLeftIcon />
        </button>
      </div>
    </aside>
  );
}
