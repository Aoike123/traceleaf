import type { Locale } from '../../lib/i18n.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { NavForwardIcon } from '../../shell/Icons.tsx';

export interface SettingsStageProps {
  lang: Locale;
  leftCompact: boolean;
  rightCollapsed: boolean;
  videoAutoCompact: boolean;
  cacheBytes: number;
  kernelConnected: boolean;
  onChangeLang: (lang: Locale) => void;
  onToggleLeftCompact: (next: boolean) => void;
  onToggleRightCollapsed: (next: boolean) => void;
  onToggleVideoAutoCompact: (next: boolean) => void;
  onOpenRightHistory: () => void;
}

const SECTIONS = [
  ['prefs-appearance', '外观与语言'],
  ['prefs-workbench', '工作台布局'],
  ['prefs-shortcuts', '常用快捷键'],
  ['prefs-system', '系统诊断'],
] as const;

const SHORTCUTS = [
  ['快速搜索跳转', 'Ctrl / ⌘ + K'],
  ['展开 / 收拢左栏', 'Ctrl / ⌘ + B'],
  ['隐藏 / 显示右侧栏', 'Ctrl / ⌘ + \\'],
  ['视频画布撤销 / 重做', 'Ctrl + Z / Shift+Z'],
];

function PreferenceSwitch({
  label,
  checked,
  onChange,
}: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <button type="button" className="wake-toggle" role="switch" aria-label={label}
      aria-checked={checked} onClick={() => onChange(!checked)}>
      <span>{checked ? '已开启' : '已关闭'}</span>
      <span className="switch-track" aria-hidden="true" aria-checked={checked} />
    </button>
  );
}

export function SettingsStage({
  lang,
  leftCompact,
  rightCollapsed,
  videoAutoCompact,
  cacheBytes,
  kernelConnected,
  onChangeLang,
  onToggleLeftCompact,
  onToggleRightCollapsed,
  onToggleVideoAutoCompact,
  onOpenRightHistory,
}: SettingsStageProps) {
  return (
    <section className="space-view">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <h1 className="detail-bar-title">偏好设置</h1>
        </div>
      </div>

      <div className="prefs-layout prefs-shell">
        <nav className="prefs-nav" aria-label="偏好设置目录">
          {SECTIONS.map(([id, label]) => (
            <a key={id} href={`#${id}`} className="workshop-index-item">{label}</a>
          ))}
        </nav>
        <div className="prefs-body-scroll">
          <div className="prefs-main prefs-form-col">
            <section aria-labelledby="prefs-appearance">
              <h2 id="prefs-appearance" className="settings-group-title" tabIndex={-1}>外观与语言</h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>视觉风格</span>
                  <span className="dim">深炭暗房</span>
                </div>
                <div className="ops-line">
                  <span>界面语言</span>
                  <DarkroomSelect
                    ariaLabel="界面语言"
                    value={lang}
                    options={[{ value: 'zh', label: '简体中文' }, { value: 'en', label: 'English' }]}
                    onChange={(value) => onChangeLang(value as Locale)}
                  />
                </div>
              </div>
            </section>

            <section aria-labelledby="prefs-workbench">
              <h2 id="prefs-workbench" className="settings-group-title" tabIndex={-1}>工作台布局</h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>进入视频项目时自动收拢左栏</span>
                  <PreferenceSwitch label="进入视频项目时自动收拢左栏" checked={videoAutoCompact}
                    onChange={onToggleVideoAutoCompact} />
                </div>
                <div className="ops-line">
                  <span>紧凑左栏模式</span>
                  <PreferenceSwitch label="紧凑左栏模式" checked={leftCompact} onChange={onToggleLeftCompact} />
                </div>
                <div className="ops-line">
                  <span>显示右侧助手与用量栏</span>
                  <PreferenceSwitch label="显示右侧助手与用量栏" checked={!rightCollapsed}
                    onChange={(visible) => onToggleRightCollapsed(!visible)} />
                </div>
              </div>
            </section>

            <section aria-labelledby="prefs-shortcuts">
              <h2 id="prefs-shortcuts" className="settings-group-title" tabIndex={-1}>常用快捷键</h2>
              <div className="shortcut-grid">
                {SHORTCUTS.map(([label, key]) => (
                  <div key={label} className="shortcut-row">
                    <span>{label}</span>
                    <kbd className="kbd-chip">{key}</kbd>
                  </div>
                ))}
              </div>
            </section>

            <section aria-labelledby="prefs-system">
              <h2 id="prefs-system" className="settings-group-title" tabIndex={-1}>系统诊断</h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>运行环境</span>
                  <span className="detail-bar-status">
                    <span className={`sdot ${kernelConnected ? 'is-ok' : 'is-warn'}`} aria-hidden="true" />
                    {kernelConnected ? '桌面内核已连接' : '浏览器预览模式'}
                  </span>
                </div>
                <button type="button" className="ops-line" onClick={onOpenRightHistory}>
                  <span>本地临时缓存 <span className="dim num">{cacheBytes} MB</span></span>
                  <span className="detail-bar-status">去历史清理 <NavForwardIcon /></span>
                </button>
              </div>
            </section>
          </div>
        </div>
      </div>
    </section>
  );
}
