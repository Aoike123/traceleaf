/**
 * Keyboard-first monochrome Command Palette (Ctrl/Cmd + K) for instant navigation
 * across spaces, video projects, git worktrees, and workbench actions.
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { SPACE_REGISTRY } from '../app/spaces.ts';
import { useWorkbench } from '../app/WorkbenchContext.tsx';
import type { SpaceId } from '../contracts/os.ts';
import { t } from '../lib/i18n.ts';
import { ZoomIcon } from './Icons.tsx';

interface PaletteCommand {
  id: string;
  group: string;
  label: string;
  hint: string;
  searchText: string;
  run: () => void;
}

const ORDERED_SPACES: SpaceId[] = [
  'ceo',
  'assets',
  'workshop',
  'strategy',
  'engines',
  'settings',
];

export function CommandPalette() {
  const wb = useWorkbench();
  const [query, setQuery] = useState('');
  const [cursor, setCursor] = useState(0);
  const prevFocusRef = useRef<HTMLElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (wb.paletteOpen) {
      prevFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setQuery('');
      setCursor(0);
    } else if (prevFocusRef.current) {
      const target = prevFocusRef.current;
      prevFocusRef.current = null;
      if (target.isConnected) target.focus();
    }
  }, [wb.paletteOpen]);

  const commands = useMemo<PaletteCommand[]>(() => {
    const list: PaletteCommand[] = [];

    for (const spaceId of ORDERED_SPACES) {
      const meta = SPACE_REGISTRY[spaceId];
      const label = t(wb.lang, meta.navKey);
      list.push({
        id: `space:${spaceId}`,
        group: t(wb.lang, 'palette.spaces'),
        label,
        hint: wb.lang === 'zh' ? meta.crumbRootZh : meta.crumbRootEn,
        searchText: `${label} ${meta.keywords.join(' ')}`,
        run: () => wb.selectSpace(spaceId),
      });
    }

    for (const proj of wb.videoProjects) {
      list.push({
        id: `video:${proj.id}`,
        group: t(wb.lang, 'palette.video'),
        label: proj.label,
        hint: `${proj.meta} · ${proj.subtitle}`,
        searchText: `video 视频 ${proj.label} ${proj.subtitle}`,
        run: () => wb.handleSelectVideoProject(proj),
      });
    }

    for (const grp of wb.codeProjects) {
      for (const wt of grp.worktrees) {
        list.push({
          id: `wt:${wt.id}`,
          group: t(wb.lang, 'palette.code'),
          label: `${grp.label} / ${wt.label}`,
          hint: wt.branch ? `${wt.branch} · ${wt.stat}` : wt.stat,
          searchText: `code worktree 代码 ${grp.label} ${wt.label} ${wt.branch ?? ''} ${wt.stat}`,
          run: () => wb.handleSelectWorktree(wt.id, wt.space),
        });
      }
    }

    for (const th of wb.threads) {
      if (th.archived || !th.parent_thread_id) continue;
      list.push({
        id: `fork:${th.id}`,
        group: t(wb.lang, 'palette.code'),
        label: `${th.title}`,
        hint: t(wb.lang, 'rail.forkBranch'),
        searchText: `fork branch 分叉 ${th.title} ${th.studio_id}`,
        run: () => wb.selectThread(th.id, th.studio_id),
      });
    }

    list.push(
      {
        id: 'act:lang',
        group: t(wb.lang, 'palette.actions'),
        label: wb.lang === 'zh' ? 'Switch UI to English' : '切换界面为简体中文',
        hint: 'Language',
        searchText: 'language en zh 语言 中文 英文',
        run: () => wb.setLang(wb.lang === 'zh' ? 'en' : 'zh'),
      },
      {
        id: 'act:left',
        group: t(wb.lang, 'palette.actions'),
        label: wb.leftCompact ? '展开左侧导航栏' : '收拢左侧导航栏',
        hint: 'Ctrl+B',
        searchText: 'left rail compact expand 左栏 折叠 展开',
        run: () => wb.setLeftCompact((v) => !v),
      },
      {
        id: 'act:right',
        group: t(wb.lang, 'palette.actions'),
        label: wb.rightCollapsed ? '展开右侧遥测栏' : '隐藏右侧遥测栏',
        hint: 'Ctrl+\\',
        searchText: 'right rail telemetry 右栏 遥测 折叠 展开',
        run: () => wb.setRightCollapsed((v) => !v),
      },
      {
        id: 'act:refresh',
        group: t(wb.lang, 'palette.actions'),
        label: t(wb.lang, 'rtab.refresh'),
        hint: 'Telemetry',
        searchText: 'refresh telemetry 刷新 遥测',
        run: () => wb.refreshTelemetry(),
      },
    );

    return list;
  }, [wb]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return commands;
    return commands.filter(
      (c) => c.label.toLowerCase().includes(q) || c.searchText.toLowerCase().includes(q),
    );
  }, [commands, query]);

  if (!wb.paletteOpen) return null;

  const safeCursor = filtered.length > 0 ? Math.min(cursor, filtered.length - 1) : 0;

  const execute = (cmd: PaletteCommand | undefined) => {
    if (!cmd) return;
    wb.setPaletteOpen(false);
    cmd.run();
  };

  return (
    <div
      className="cmd-palette-backdrop"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) wb.setPaletteOpen(false);
      }}
    >
      <div
        className="cmd-palette"
        role="dialog"
        aria-modal="true"
        aria-label={t(wb.lang, 'titlebar.quickJump')}
        onKeyDown={(e) => {
          if (e.key === 'Tab') {
            e.preventDefault();
            inputRef.current?.focus();
          }
        }}
      >
        <div className="cmd-palette-search">
          <ZoomIcon size={14} />
          <input
            ref={inputRef}
            autoFocus
            value={query}
            placeholder={t(wb.lang, 'palette.placeholder')}
            onChange={(e) => {
              setQuery(e.target.value);
              setCursor(0);
            }}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault();
                setCursor((i) => (filtered.length > 0 ? (i + 1) % filtered.length : 0));
              } else if (e.key === 'ArrowUp') {
                e.preventDefault();
                setCursor((i) =>
                  filtered.length > 0 ? (i - 1 + filtered.length) % filtered.length : 0,
                );
              } else if (e.key === 'Enter') {
                e.preventDefault();
                execute(filtered[safeCursor]);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                wb.setPaletteOpen(false);
              }
            }}
          />
          <kbd className="kbd-chip">Esc</kbd>
        </div>

        <div className="cmd-palette-list" role="listbox">
          {filtered.length === 0 ? (
            <div className="cmd-palette-empty">{t(wb.lang, 'palette.empty')}</div>
          ) : (
            filtered.map((cmd, idx) => {
              const showGroup = idx === 0 || filtered[idx - 1].group !== cmd.group;
              return (
                <div key={cmd.id}>
                  {showGroup && <div className="cmd-palette-group">{cmd.group}</div>}
                  <button
                    type="button"
                    role="option"
                    aria-selected={idx === safeCursor}
                    className="cmd-palette-item"
                    onMouseEnter={() => setCursor(idx)}
                    onClick={() => execute(cmd)}
                  >
                    <span className="ellipsis">{cmd.label}</span>
                    <span className="dim num" style={{ fontSize: 11, flex: 'none' }}>
                      {cmd.hint}
                    </span>
                  </button>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
