import { MoonIcon, PanelRightIcon, SunIcon } from './Icons.tsx';

export interface TitleBarProps {
  crumbRoot: string;
  crumbCurrent: string;
  parallelCount: number;
  pendingCount: number;
  costUsd: number;
  theme: 'dark' | 'light';
  rightCollapsed: boolean;
  onToggleTheme: () => void;
  onToggleRight: () => void;
  onOpenInbox: () => void;
}

export function TitleBar({
  crumbRoot,
  crumbCurrent,
  parallelCount,
  pendingCount,
  costUsd,
  theme,
  rightCollapsed,
  onToggleTheme,
  onToggleRight,
  onOpenInbox,
}: TitleBarProps) {
  return (
    <header className="titlebar">
      <div className="tb-left">
        <span className="tb-brand-dot" aria-hidden="true" />
        <div className="tb-crumb ellipsis">
          <span>{crumbRoot}</span>
          <span aria-hidden="true">/</span>
          <strong className="ellipsis">{crumbCurrent}</strong>
        </div>
      </div>

      <div className="tb-right">
        <span className="tb-chip num" title="当前并发执行中的任务">
          <span className="ring-pulse" aria-hidden="true" />
          {parallelCount} 路并行
        </span>
        <button
          type="button"
          className="tb-chip num is-clickable"
          onClick={onOpenInbox}
          title="打开 CEO 收件箱"
        >
          <span className={`sdot ${pendingCount > 0 ? 'is-warn' : 'is-ok'}`} aria-hidden="true" />
          待审 {pendingCount}
        </button>
        <span className="tb-chip num" title="实时累计消耗">
          ${costUsd.toFixed(2)}
        </span>
        <button
          type="button"
          className="tb-icon-btn"
          onClick={onToggleTheme}
          title="切换日光 / 暗色模式"
          aria-label="切换明暗"
        >
          {theme === 'dark' ? <SunIcon /> : <MoonIcon />}
        </button>
        <button
          type="button"
          className="tb-icon-btn"
          onClick={onToggleRight}
          title="折叠 / 展开右侧紧凑栏"
          aria-label="折叠或展开右侧栏"
          aria-pressed={!rightCollapsed}
        >
          <PanelRightIcon />
        </button>
      </div>
    </header>
  );
}
