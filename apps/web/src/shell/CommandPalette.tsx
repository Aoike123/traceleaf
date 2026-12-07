/**
 * Keyboard-first monochrome Command Palette (Ctrl/Cmd + K) for instant navigation
 * across top-left plugins, departments/employees, video projects, git worktrees,
 * and workbench actions.
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import { LEFT_PLUGIN_STACK } from '../app/spaces.ts';
import { useWorkbench } from '../app/WorkbenchContext.tsx';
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

export function CommandPalette() {
  const wb = useWorkbench();
  const [query, setQuery] = useState('');
  const [cursor, setCursor] = useState(0);
  const prevFocusRef = useRef<HTMLElement | null>(null);
  const wasOpenRef = useRef(false);
  const paletteRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEscapeLayer(2, wb.paletteOpen, () => {
    wb.setPaletteOpen(false);
    return true;
  });

  useEffect(() => {
    if (wb.paletteOpen) {
      wasOpenRef.current = true;
      prevFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setQuery('');
      setCursor(0);
      requestAnimationFrame(() => inputRef.current?.focus());
    } else if (wasOpenRef.current) {
      wasOpenRef.current = false;
      const target = prevFocusRef.current;
      prevFocusRef.current = null;
      if (target && target.isConnected) target.focus();
    }
  }, [wb.paletteOpen]);

  const commands = useMemo<PaletteCommand[]>(() => {
    const list: PaletteCommand[] = [];

    for (const plugin of LEFT_PLUGIN_STACK) {
      const label = wb.lang === 'zh' ? plugin.labelZh : plugin.labelEn;
      list.push({
        id: `plugin:${plugin.id}`,
        group: '插件面板',
        label,
        hint: plugin.descriptionZh,
        searchText: `${label} ${plugin.keywords.join(' ')}`,
        run: () => wb.setActiveOverlay(plugin.id),
      });
    }

    for (const emp of wb.employees) {
      const dept = wb.departments.find((d) => d.id === emp.department_id);
      list.push({
        id: `emp:${emp.id}`,
        group: '数字员工',
        label: `${dept ? `${dept.name} / ` : ''}${emp.name}`,
        hint: emp.view_kind === 'video' ? '视频工作区' : '研发工作区',
        searchText: `employee dept 部门 员工 ${dept?.name ?? ''} ${emp.name} ${emp.role_id}`,
        run: () => wb.selectEmployee(emp.id),
      });
    }

    for (const proj of wb.videoProjects) {
      list.push({
        id: `video:${proj.id}`,
        group: t(wb.lang, 'palette.video'),
        label: proj.label,
        hint: `${proj.meta} · ${proj.subtitle}`,
        searchText: `video 视频 ${proj.label} ${proj.subtitle}`,
        run: () => {
          wb.setActiveOverlay(null);
          wb.handleSelectVideoProject(proj);
        },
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
          run: () => {
            wb.setActiveOverlay(null);
            wb.handleSelectWorktree(wt.id, wt.space);
          },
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
        run: () => {
          wb.setActiveOverlay(null);
          wb.selectThread(th.id, th.studio_id);
        },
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
        label: wb.rightCollapsed ? '展开右侧工作区面板' : '隐藏右侧工作区面板',
        hint: 'Ctrl+\\',
        searchText: 'right slot inspector panel 右栏 面板 折叠 展开',
        run: () => wb.setRightCollapsed((v) => !v),
      },
      {
        id: 'act:lens',
        group: t(wb.lang, 'palette.actions'),
        label: '切换 agy-lens 算力监控浮窗',
        hint: 'agy-lens',
        searchText: 'agy-lens telemetry quota history 算力 监控 额度',
        run: () => wb.setLensPopoverOpen((v) => !v),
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

  const safeCursor = filtered.length > 0 ? Math.min(cursor, filtered.length - 1) : 0;

  useEffect(() => {
    if (!wb.paletteOpen) return;
    optionRefs.current[safeCursor]?.scrollIntoView({ block: 'nearest' });
  }, [safeCursor, wb.paletteOpen]);

  if (!wb.paletteOpen) return null;

  const execute = (cmd: PaletteCommand | undefined) => {
    if (!cmd) return;
    wb.setPaletteOpen(false);
    cmd.run();
  };

  return (
    <div
      className="cmd-palette-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) wb.setPaletteOpen(false);
      }}
    >
      <div
        ref={paletteRef}
        className="cmd-palette"
        role="dialog"
        aria-modal="true"
        aria-label={t(wb.lang, 'titlebar.quickJump')}
        onKeyDown={(e) => {
          if (e.key === 'Tab') {
            const container = paletteRef.current;
            if (!container) return;
            const focusables = Array.from(
              container.querySelectorAll<HTMLElement>(
                'input:not([disabled]), button:not([disabled]), [tabindex]:not([tabindex="-1"])',
              ),
            );
            if (focusables.length === 0) return;
            const first = focusables[0]!;
            const last = focusables[focusables.length - 1]!;
            if (e.shiftKey && document.activeElement === first) {
              e.preventDefault();
              last.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
              e.preventDefault();
              first.focus();
            }
          }
        }}
      >
        <div className="cmd-palette-head">
          <ZoomIcon size={15} />
          <input
            ref={inputRef}
            className="cmd-palette-input"
            value={query}
            placeholder={t(wb.lang, 'palette.placeholder')}
            onChange={(e) => {
              setQuery(e.target.value);
              setCursor(0);
            }}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault();
                setCursor((prev) =>
                  filtered.length === 0 ? 0 : (prev + 1) % filtered.length,
                );
              } else if (e.key === 'ArrowUp') {
                e.preventDefault();
                setCursor((prev) =>
                  filtered.length === 0 ? 0 : (prev - 1 + filtered.length) % filtered.length,
                );
              } else if (e.key === 'Enter') {
                e.preventDefault();
                execute(filtered[safeCursor]);
              }
            }}
          />
          <span className="tb-kbd">Esc</span>
        </div>

        <div className="cmd-palette-list" role="listbox">
          {filtered.length === 0 ? (
            <div className="cmd-palette-empty">{t(wb.lang, 'palette.empty')}</div>
          ) : (
            filtered.map((cmd, idx) => (
              <button
                key={cmd.id}
                ref={(el) => {
                  optionRefs.current[idx] = el;
                }}
                type="button"
                role="option"
                aria-selected={idx === safeCursor}
                className={`cmd-palette-item ${idx === safeCursor ? 'is-selected' : ''}`}
                onMouseEnter={() => setCursor(idx)}
                onClick={() => execute(cmd)}
              >
                <span className="cmd-palette-group">{cmd.group}</span>
                <span className="cmd-palette-label ellipsis">{cmd.label}</span>
                <span className="cmd-palette-hint ellipsis">{cmd.hint}</span>
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
