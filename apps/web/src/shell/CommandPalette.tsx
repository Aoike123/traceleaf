import {
  isLegacySystemInboxThread,
  resolveAtomicJumpBinding,
  type AtomicJumpTargetInput,
} from '../app/hooks/threadTargetResolution.ts';
/**
 * Keyboard-first monochrome Command Palette (Ctrl/Cmd + K) for instant navigation
 * across top-left plugins, departments/employees, video projects, git worktrees,
 * and workbench actions.
 */
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { SurfaceHostProvider, useEscapeLayer } from '../app/contexts/ShellNavigationContext.tsx';
import { isImeComposingEvent } from '../app/contexts/shellLayoutState.ts';
import { LEFT_PLUGIN_STACK } from '../app/spaces.ts';
import {
  useKernelSession,
  useOperationsCatalog,
  useShellNavigation,
} from '../app/WorkbenchContext.tsx';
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
  const nav = useShellNavigation();
  const ops = useOperationsCatalog();
  const session = useKernelSession();
  const [query, setQuery] = useState('');
  const [cursor, setCursor] = useState(0);
  const prevFocusRef = useRef<HTMLElement | null>(null);
  const wasOpenRef = useRef(false);
  const paletteRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const [composing, setComposing] = useState(false);
  const composingRef = useRef(false);
  const listboxId = useId();

  useEscapeLayer(
    2,
    nav.paletteOpen,
    () => {
      if (composingRef.current) return false;
      nav.setPaletteOpen(false);
      return true;
    },
    'command-palette',
  );

  // Capture the return target while it is still mounted, including reduced-motion
  // handoffs that remove the old dialog in the same commit that opens the palette.
  useEffect(() => {
    if (nav.paletteOpen) return;
    const rememberFocus = () => {
      const active = document.activeElement;
      if (!(active instanceof HTMLElement) || active === document.body || active.closest('.cmd-palette')) return;
      const dialog = active.closest('.tb-popover-card');
      const menu = active.closest('.tb-overflow-menu');
      const owner = dialog ?? menu;
      const trigger = owner && document.querySelector<HTMLElement>(`[aria-controls="${CSS.escape(owner.id)}"]`);
      prevFocusRef.current = trigger && !trigger.getClientRects().length
        ? document.querySelector('.titlebar .tb-overflow-btn') : trigger ?? active;
    };
    if (!wasOpenRef.current) rememberFocus();
    document.addEventListener('focusin', rememberFocus);
    return () => document.removeEventListener('focusin', rememberFocus);
  }, [nav.paletteOpen]);

  useLayoutEffect(() => {
    if (nav.paletteOpen) {
      wasOpenRef.current = true;
      setQuery('');
      setCursor(0);
      inputRef.current?.focus();
    }
  }, [nav.paletteOpen]);

  // Passive effect runs after parent App.tsx layout effect removes `inert` from `.app-shell-root`.
  useEffect(() => {
    if (!nav.paletteOpen && wasOpenRef.current) {
      wasOpenRef.current = false;
      const target = prevFocusRef.current;
      prevFocusRef.current = null;
      const active = typeof document !== 'undefined' ? document.activeElement : null;
      const focusOwnedByPalette =
        active === null ||
        active.tagName === 'BODY' ||
        active.tagName === 'HTML' ||
        Boolean(paletteRef.current && paletteRef.current.contains(active));
      if (focusOwnedByPalette) {
        if (target && target.isConnected && target.getClientRects().length > 0 && !target.closest('[inert]')) {
          target.focus();
        } else {
          document.querySelector<HTMLElement>('.titlebar .tb-overflow-btn, .center-stage')?.focus();
        }
      }
    }
  }, [nav.paletteOpen]);

  const commands = useMemo<PaletteCommand[]>(() => {
    if (!nav.paletteOpen) return [];
    const list: PaletteCommand[] = [];

    for (const plugin of LEFT_PLUGIN_STACK) {
      const label = nav.lang === 'zh' ? plugin.labelZh : plugin.labelEn;
      const hint = nav.lang === 'zh' ? plugin.descriptionZh : plugin.descriptionEn;
      list.push({
        id: `plugin:${plugin.id}`,
        group: nav.lang === 'en' ? 'Plugins' : '插件面板',
        label,
        hint,
        searchText: `${label} ${plugin.keywords.join(' ')}`,
        run: () => nav.setActiveOverlay(plugin.id),
      });
    }

    for (const emp of ops.employees) {
      const dept = ops.departments.find((d) => d.id === emp.department_id);
      list.push({
        id: `emp:${emp.id}`,
        group: nav.lang === 'en' ? 'Employees' : '数字员工',
        label: `${dept ? `${dept.name} / ` : ''}${emp.name}`,
        hint:
          emp.view_kind === 'video'
            ? nav.lang === 'en'
              ? 'Video Studio'
              : '视频工作区'
            : nav.lang === 'en'
              ? 'Code Studio'
              : '研发工作区',
        searchText: `employee dept 部门 员工 ${dept?.name ?? ''} ${emp.name} ${emp.role_id}`,
        run: () => session.selectEmployee(emp.id),
      });
    }

    const targetHint = (target: AtomicJumpTargetInput) => {
      const bound = resolveAtomicJumpBinding({ target, employees: ops.employees,
        activeEmployee: session.activeEmployee, codeProjects: ops.codeProjects,
        videoProjects: ops.videoProjects, threads: session.threads });
      return bound.employee && bound.employee.id !== session.activeEmployee?.id
        ? (nav.lang === 'en' ? ' · Switch to ' : ' · 切换至 ') + bound.employee.name : '';
    };
    for (const proj of ops.videoProjects) {
      const target = { studioId: 'video', workspaceId: proj.workspaceId, videoProject: proj };
      const crossNote = targetHint(target);
      list.push({
        id: `video:${proj.id}`,
        group: t(nav.lang, 'palette.video'),
        label: proj.label,
        hint: `${proj.meta} · ${proj.subtitle}${crossNote}`,
        searchText: `video 视频 ${proj.label} ${proj.subtitle}`,
        run: () =>
          session.jumpToTarget(target),
      });
    }

    for (const grp of ops.codeProjects) {
      for (const wt of grp.worktrees) {
        const target = { studioId: wt.space, workspaceId: grp.workspaceId, worktreeId: wt.id };
        const crossNote = targetHint(target);
        list.push({
          id: `wt:${grp.id}:${wt.id}`,
          group: t(nav.lang, 'palette.code'),
          label: `${grp.label} / ${wt.label}`,
          hint: `${wt.branch ? `${wt.branch} · ${wt.stat}` : wt.stat}${crossNote}`,
          searchText: `code worktree 代码 ${grp.label} ${wt.label} ${wt.branch ?? ''} ${wt.stat}`,
          run: () =>
            session.jumpToTarget(target),
        });
      }
    }

    for (const th of session.threads) {
      if (th.archived || isLegacySystemInboxThread(th)) continue;
      const target = {
        studioId: th.studio_id, workspaceId: th.workspace_id,
        threadId: th.id, employeeId: th.employee_id,
      };
      const kind = th.parent_thread_id ? t(nav.lang, 'rail.forkBranch') : (nav.lang === 'en' ? 'Thread' : '会话');
      list.push({
        id: `thread:${th.id}`,
        group: t(nav.lang, th.studio_id === 'video' ? 'palette.video' : 'palette.code'),
        label: th.title,
        hint: kind + targetHint(target),
        searchText: [kind, 'thread', '会话', th.title, th.studio_id, th.isolation_ref, th.workspace_id].join(' '),
        run: () => session.jumpToTarget(target),
      });
    }

    list.push(
      {
        id: 'act:lang',
        group: t(nav.lang, 'palette.actions'),
        label: nav.lang === 'zh' ? 'Switch UI to English' : '切换界面为简体中文',
        hint: 'Language',
        searchText: 'language en zh 语言 中文 英文',
        run: () => nav.setLang(nav.lang === 'zh' ? 'en' : 'zh'),
      },
      {
        id: 'act:left',
        group: t(nav.lang, 'palette.actions'),
        label:
          nav.lang === 'en'
            ? nav.leftCompact
              ? 'Expand Left Navigation Rail'
              : 'Collapse Left Navigation Rail'
            : nav.leftCompact
              ? '展开左侧导航栏'
              : '收拢左侧导航栏',
        hint: 'Ctrl+B',
        searchText: 'left rail compact expand 左栏 折叠 展开',
        run: () => nav.setLeftCompact((v) => !v),
      },
      {
        id: 'act:right',
        group: t(nav.lang, 'palette.actions'),
        label:
          nav.lang === 'en'
            ? nav.rightCollapsed
              ? 'Show Right Workspace Panel'
              : 'Hide Right Workspace Panel'
            : nav.rightCollapsed
              ? '展开右侧工作区面板'
              : '隐藏右侧工作区面板',
        hint: 'Ctrl+\\',
        searchText: 'right slot inspector panel 右栏 面板 折叠 展开',
        run: () => nav.setRightCollapsed((v) => !v),
      },
      {
        id: 'act:lens',
        group: t(nav.lang, 'palette.actions'),
        label:
          nav.lang === 'en'
            ? 'Toggle agy-lens Telemetry Popover'
            : '切换 agy-lens 算力监控浮窗',
        hint: 'agy-lens',
        searchText: 'agy-lens telemetry quota history 算力 监控 额度',
        run: () => nav.setLensPopoverOpen((v) => !v),
      },
      {
        id: 'act:refresh',
        group: t(nav.lang, 'palette.actions'),
        label: t(nav.lang, 'rtab.refresh'),
        hint: 'Telemetry',
        searchText: 'refresh telemetry 刷新 遥测',
        run: () => session.refreshTelemetry(),
      },
    );

    return list;
  }, [
    nav.paletteOpen,
    nav.lang,
    nav.lastStudio,
    nav.space,
    nav.leftCompact,
    nav.rightCollapsed,
    nav.setActiveOverlay,
    nav.setLang,
    nav.setLeftCompact,
    nav.setRightCollapsed,
    nav.setLensPopoverOpen,
    ops.codeProjects,
    ops.departments,
    ops.employees,
    ops.videoProjects,
    session.activeEmployee,
    session.jumpToTarget,
    session.refreshTelemetry,
    session.selectEmployee,
    session.threads,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return commands;
    return commands.filter(
      (c) => c.label.toLowerCase().includes(q) || c.searchText.toLowerCase().includes(q),
    );
  }, [commands, query]);

  const safeCursor = filtered.length > 0 ? Math.min(cursor, filtered.length - 1) : 0;

  useEffect(() => {
    if (!nav.paletteOpen) return;
    optionRefs.current[safeCursor]?.scrollIntoView({ block: 'nearest' });
  }, [safeCursor, nav.paletteOpen]);

  if (!nav.paletteOpen) return null;

  const execute = (cmd: PaletteCommand | undefined) => {
    if (!cmd) return;
    nav.setPaletteOpen(false);
    nav.requestNavigation(cmd.run);
  };

  const activeOptionId =
    filtered.length > 0 && filtered[safeCursor]
      ? `${listboxId}-opt-${safeCursor}`
      : undefined;

  return (
    <SurfaceHostProvider surfaceId="command-palette">
      <div
        className="cmd-palette-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) nav.setPaletteOpen(false);
      }}
    >
      <div
        ref={paletteRef}
        className="cmd-palette"
        role="dialog"
        aria-modal="true"
        aria-label={t(nav.lang, 'titlebar.quickJump')}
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
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={true}
            aria-controls={listboxId}
            aria-activedescendant={activeOptionId}
            aria-label={t(nav.lang, 'titlebar.quickJump')}
            data-ime-composing={composing ? 'true' : undefined}
            value={query}
            placeholder={t(nav.lang, 'palette.placeholder')}
            onCompositionStart={() => {
              composingRef.current = true;
              setComposing(true);
            }}
            onCompositionEnd={() => {
              composingRef.current = false;
              setComposing(false);
            }}
            onBlur={() => {
              composingRef.current = false;
              setComposing(false);
            }}
            onChange={(e) => {
              setQuery(e.target.value);
              setCursor(0);
            }}
            onKeyDown={(e) => {
              if (isImeComposingEvent(e, composingRef.current)) {
                return;
              }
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

        <div
          id={listboxId}
          className="cmd-palette-list"
          role="listbox"
          aria-label={t(nav.lang, 'titlebar.quickJump')}
        >
          {filtered.length === 0 ? (
            <div className="cmd-palette-empty">{t(nav.lang, 'palette.empty')}</div>
          ) : (
            filtered.map((cmd, idx) => (
              <button
                key={cmd.id}
                id={`${listboxId}-opt-${idx}`}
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
    </SurfaceHostProvider>
  );
}
