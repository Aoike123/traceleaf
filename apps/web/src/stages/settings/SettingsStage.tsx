import { useRef, useState } from 'react';
import type { Locale } from '../../lib/i18n.ts';
import { detectBridgeMode, type BridgeStatus } from '../../lib/bridge.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { NavForwardIcon } from '../../shell/Icons.tsx';
import {
  DEFAULT_ASPECT_STORAGE_KEY,
  DEFAULT_FPS_STORAGE_KEY,
} from '../../studios/video/ports/videoPortShared.ts';

export interface SettingsStageProps {
  lang: Locale;
  leftCompact: boolean;
  rightCollapsed: boolean;
  videoAutoCompact: boolean;
  cacheBytes: number;
  kernelConnected: boolean;
  bridgeStatus?: BridgeStatus;
  bridgeError?: string;
  onChangeLang: (lang: Locale) => void;
  onToggleLeftCompact: (next: boolean) => void;
  onToggleRightCollapsed: (next: boolean) => void;
  onToggleVideoAutoCompact: (next: boolean) => void;
  onOpenRightHistory: () => void;
}

const SECTIONS = [
  ['prefs-appearance', '外观与语言'],
  ['prefs-workbench', '工作台布局'],
  ['prefs-defaults', '画幅与默认参数'],
  ['prefs-shortcuts', '常用快捷键'],
  ['prefs-system', '系统诊断'],
] as const;

const ASPECT_KEY = DEFAULT_ASPECT_STORAGE_KEY;
const FPS_KEY = DEFAULT_FPS_STORAGE_KEY;

const SHORTCUTS = [
  ['快速搜索跳转', 'Ctrl / ⌘ + K'],
  ['展开 / 收拢左栏', 'Ctrl / ⌘ + B'],
  ['隐藏 / 显示右侧栏', 'Ctrl / ⌘ + \\'],
  ['切换专注模式', 'Shift + \\'],
  ['逐层退出浮层 / 退出专注', 'Esc'],
  ['视频画布撤销 / 重做', 'Ctrl + Z / Shift + Z'],
  ['画布平移 / 导演监视器播放', 'Space'],
  ['监视器慢放 / 暂停 / 快放', 'J / K / L'],
  ['时间轴在播放头处分割片段', 'S'],
  ['删除选中节点 / 片段', 'Delete'],
];

function readLocalPref(key: string, fallback: string): string {
  try {
    return window.localStorage.getItem(key) || fallback;
  } catch {
    return fallback;
  }
}

function writeLocalPref(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Ignore storage quota / privacy failures.
  }
}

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
      <span className="dk-switch-track" aria-hidden="true" aria-checked={checked} />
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
  bridgeStatus,
  bridgeError,
  onChangeLang,
  onToggleLeftCompact,
  onToggleRightCollapsed,
  onToggleVideoAutoCompact,
  onOpenRightHistory,
}: SettingsStageProps) {
  const [activeSection, setActiveSection] = useState<string>(SECTIONS[0][0]);
  const [defaultAspect, setDefaultAspect] = useState<string>(() => readLocalPref(ASPECT_KEY, '16:9'));
  const [defaultFps, setDefaultFps] = useState<string>(() => readLocalPref(FPS_KEY, '24'));
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const bridgeMode = detectBridgeMode();
  const effectiveStatus: BridgeStatus =
    bridgeStatus ?? (kernelConnected ? 'connected' : 'preview');

  const handleScroll = () => {
    const container = scrollRef.current;
    if (!container) return;
    const top = container.getBoundingClientRect().top;
    let current: string = SECTIONS[0][0];
    for (const [id] of SECTIONS) {
      const el = document.getElementById(id);
      if (el && el.getBoundingClientRect().top - top <= 80) current = id;
    }
    setActiveSection(current);
  };

  return (
    <section className="space-view" data-testid="settings-stage">
      <div className="prefs-shell">
        <nav className="prefs-nav" aria-label="偏好设置目录">
          {SECTIONS.map(([id, label]) => (
            <a
              key={id}
              href={`#${id}`}
              className="prefs-nav-item"
              aria-current={activeSection === id ? 'location' : undefined}
              onClick={() => setActiveSection(id)}
            >
              {label}
            </a>
          ))}
        </nav>
        <div ref={scrollRef} className="prefs-body-scroll" onScroll={handleScroll}>
          <div className="prefs-form-col">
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
                  <span>显示当前工作区右侧栏</span>
                  <PreferenceSwitch label="显示当前工作区右侧栏" checked={!rightCollapsed}
                    onChange={(visible) => onToggleRightCollapsed(!visible)} />
                </div>
              </div>
            </section>

            <section aria-labelledby="prefs-defaults">
              <h2 id="prefs-defaults" className="settings-group-title" tabIndex={-1}>画幅与默认参数</h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>新建项目默认画幅</span>
                  <DarkroomSelect
                    ariaLabel="新建项目默认画幅"
                    value={defaultAspect}
                    options={[
                      { value: '16:9', label: '16:9 横屏剧集' },
                      { value: '9:16', label: '9:16 竖屏短剧' },
                      { value: '2.39:1', label: '2.39:1 宽银幕电影' },
                    ]}
                    onChange={(value) => {
                      setDefaultAspect(value);
                      writeLocalPref(ASPECT_KEY, value);
                    }}
                  />
                </div>
                <div className="ops-line">
                  <span>时间轴默认帧率</span>
                  <DarkroomSelect
                    ariaLabel="时间轴默认帧率"
                    value={defaultFps}
                    options={[
                      { value: '24', label: '24 fps (电影标准)' },
                      { value: '25', label: '25 fps (广播 PAL)' },
                      { value: '30', label: '30 fps (流媒体)' },
                      { value: '60', label: '60 fps (高帧率)' },
                    ]}
                    onChange={(value) => {
                      setDefaultFps(value);
                      writeLocalPref(FPS_KEY, value);
                    }}
                  />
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
                  <span className="status-chip" title={bridgeError}>
                    <span
                      className={`sdot ${
                        effectiveStatus === 'connected'
                          ? 'is-ok'
                          : effectiveStatus === 'error'
                            ? 'is-crit'
                            : 'is-warn'
                      }`}
                      aria-hidden="true"
                    />
                    {effectiveStatus === 'connected'
                      ? '桌面内核已连接'
                      : effectiveStatus === 'connecting'
                        ? '正在连接桌面内核…'
                        : effectiveStatus === 'error'
                          ? '桌面内核连接失败'
                          : '浏览器预览模式'}
                  </span>
                </div>
                <div className="ops-line">
                  <span>桥接模式</span>
                  <span className="dim">
                    {bridgeMode.mode === 'tauri'
                      ? effectiveStatus === 'connected'
                        ? 'Tauri 原生通道（已握手）'
                        : effectiveStatus === 'error'
                          ? `Tauri 原生通道（初始化异常：${bridgeError ?? '未知'}）`
                          : 'Tauri 原生通道（等待握手）'
                      : '[模拟预览] 离线沙盒'}
                  </span>
                </div>
                <button type="button" className="ops-line" onClick={onOpenRightHistory}>
                  <span>本地临时缓存 <span className="dim num">{cacheBytes} MB</span></span>
                  <span className="status-chip">去历史清理 <NavForwardIcon /></span>
                </button>
              </div>
            </section>
          </div>
        </div>
      </div>
    </section>
  );
}
