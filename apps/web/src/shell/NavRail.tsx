import {
  Activity,
  BookOpen,
  Code2,
  Film,
  Moon,
  Network,
  Sun,
} from 'lucide-react';
import type { NavSection } from '../contracts/os.ts';

interface NavRailProps {
  active: NavSection;
  onSelect: (section: NavSection) => void;
  theme: 'dark' | 'light';
  onToggleTheme: () => void;
  kernelConnected: boolean;
}

const ITEMS: Array<{ id: NavSection; label: string; icon: typeof Film }> = [
  { id: 'video', label: 'Video Studio 视频工作室', icon: Film },
  { id: 'code', label: 'Code Studio 代码工作室', icon: Code2 },
  { id: 'pools', label: '通道与组织中心', icon: Network },
  { id: 'cfo', label: 'CFO 精确驾驶舱', icon: Activity },
  { id: 'sop', label: 'SOP 做法库', icon: BookOpen },
];

export function NavRail({
  active,
  onSelect,
  theme,
  onToggleTheme,
  kernelConnected,
}: NavRailProps) {
  return (
    <aside className="nav-rail" aria-label="公司导航轨">
      <div className="nav-rail-group">
        <div
          title={kernelConnected ? 'Meridian Rust 内核已连接' : '预览模式（未连接 Tauri Rust 内核）'}
          style={{
            width: 34,
            height: 28,
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            fontWeight: 600,
            fontSize: 12,
            letterSpacing: '0.08em',
            color: 'var(--vw-sel-2)',
            borderBottom: '1px solid var(--vw-line)',
            marginBottom: 4,
          }}
        >
          MRD
        </div>
        {ITEMS.map((item) => {
          const Icon = item.icon;
          const isActive = active === item.id;
          return (
            <button
              key={item.id}
              type="button"
              className={`nav-rail-btn ${isActive ? 'active' : ''}`}
              title={item.label}
              aria-label={item.label}
              aria-current={isActive ? 'page' : undefined}
              onClick={() => onSelect(item.id)}
            >
              <Icon size={18} strokeWidth={1.6} />
            </button>
          );
        })}
      </div>

      <div className="nav-rail-group">
        <button
          type="button"
          className="nav-rail-btn"
          title={theme === 'dark' ? '切换日光看片灯箱主题' : '切换 D65 暗房主题'}
          aria-label="切换明暗主题"
          onClick={onToggleTheme}
        >
          {theme === 'dark' ? (
            <Sun size={17} strokeWidth={1.6} />
          ) : (
            <Moon size={17} strokeWidth={1.6} />
          )}
        </button>
      </div>
    </aside>
  );
}
