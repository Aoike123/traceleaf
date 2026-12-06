/**
 * Settings stage for theme polarity switching and local cache shortcut.
 */
import type { SpaceId } from '../lib/workspace-fixtures.ts';

export interface SettingsStageProps {
  theme: 'dark' | 'light';
  cacheBytes: number;
  onChangeTheme: (theme: 'dark' | 'light') => void;
  onOpenSpace: (space: SpaceId) => void;
}

export function SettingsStage({
  theme,
  cacheBytes,
  onChangeTheme,
  onOpenSpace,
}: SettingsStageProps) {
  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <span className="detail-bar-title">设置</span>
        </div>
      </div>
      <div className="detail-scroll">
        <div className="detail-stream-col">
          <label className="ops-line">
            外观
            <select
              value={theme}
              onChange={(e) => onChangeTheme(e.target.value as 'dark' | 'light')}
            >
              <option value="dark">深色</option>
              <option value="light">浅色</option>
            </select>
          </label>
          <div className="ops-line">
            <span>本地缓存 · {cacheBytes} MB</span>
            <button className="btn-xs" onClick={() => onOpenSpace('cleanup')}>
              清理与缓存
            </button>
          </div>
        </div>
      </div>
    </section>
  );
}
