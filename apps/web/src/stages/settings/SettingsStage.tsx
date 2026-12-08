import { useRef, useState } from 'react';
import { getQuickJumpShortcutLabel, t, type Locale, type TranslationKey } from '../../lib/i18n.ts';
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

const SECTIONS: ReadonlyArray<readonly [string, TranslationKey]> = [
  ['prefs-appearance', 'settings.secAppearance'],
  ['prefs-workbench', 'settings.secWorkbench'],
  ['prefs-defaults', 'settings.secDefaults'],
  ['prefs-shortcuts', 'settings.secShortcuts'],
  ['prefs-system', 'settings.secSystem'],
];

const ASPECT_KEY = DEFAULT_ASPECT_STORAGE_KEY;
const FPS_KEY = DEFAULT_FPS_STORAGE_KEY;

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
  lang,
  label,
  checked,
  onChange,
}: {
  lang: Locale;
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
      <span className="dim" style={{ fontSize: 11 }}>{checked ? t(lang, 'settings.switchOn') : t(lang, 'settings.switchOff')}</span>
      <button type="button" className="wake-toggle" role="switch" aria-label={label}
        aria-checked={checked} onClick={() => onChange(!checked)}>
        <span className="dk-switch-track" aria-hidden="true" aria-checked={checked} />
      </button>
    </div>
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
  const [activeSection, setActiveSection] = useState<string>(SECTIONS[0]![0]);
  const [defaultAspect, setDefaultAspect] = useState<string>(() => readLocalPref(ASPECT_KEY, '16:9'));
  const [defaultFps, setDefaultFps] = useState<string>(() => readLocalPref(FPS_KEY, '24'));
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const bridgeMode = detectBridgeMode();
  const effectiveStatus: BridgeStatus =
    bridgeStatus ?? (kernelConnected ? 'connected' : 'preview');
  const modPrefix = getQuickJumpShortcutLabel() === '⌘K' ? '⌘' : 'Ctrl';

  const shortcuts: Array<[string, string]> = [
    [t(lang, 'settings.scQuickJump'), `${modPrefix} + K`],
    [t(lang, 'settings.scLeftRail'), `${modPrefix} + B`],
    [t(lang, 'settings.scRightRail'), `${modPrefix} + \\`],
    [t(lang, 'settings.scFocusMode'), 'Shift + \\'],
    [t(lang, 'settings.scEscape'), 'Esc'],
    [t(lang, 'settings.scUndoRedo'), `${modPrefix} + Z / Shift + Z`],
    [t(lang, 'settings.scPlayPan'), 'Space'],
    [t(lang, 'settings.scJkl'), 'J / K / L'],
    [t(lang, 'settings.scSplit'), 'S'],
    [t(lang, 'settings.scDelete'), 'Delete'],
  ];

  const handleScroll = () => {
    const container = scrollRef.current;
    if (!container) return;
    const top = container.getBoundingClientRect().top;
    let current: string = SECTIONS[0]![0];
    for (const [id] of SECTIONS) {
      const el = document.getElementById(id);
      if (el && el.getBoundingClientRect().top - top <= 80) current = id;
    }
    setActiveSection(current);
  };

  return (
    <section className="space-view" data-testid="settings-stage">
      <div className="prefs-shell">
        <nav className="prefs-nav" aria-label={t(lang, 'settings.navAria')}>
          {SECTIONS.map(([id, key]) => (
            <a
              key={id}
              href={`#${id}`}
              className="prefs-nav-item"
              aria-current={activeSection === id ? 'location' : undefined}
              onClick={() => setActiveSection(id)}
            >
              {t(lang, key)}
            </a>
          ))}
        </nav>
        <div ref={scrollRef} className="prefs-body-scroll" onScroll={handleScroll}>
          <div className="prefs-form-col">
            <section aria-labelledby="prefs-appearance">
              <h2 id="prefs-appearance" className="settings-group-title" tabIndex={-1}>
                {t(lang, 'settings.secAppearance')}
              </h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>{t(lang, 'settings.visualTheme')}</span>
                  <span className="dim">{t(lang, 'settings.themeName')}</span>
                </div>
                <div className="ops-line">
                  <span>{t(lang, 'settings.uiLanguage')}</span>
                  <DarkroomSelect
                    ariaLabel={t(lang, 'settings.uiLanguage')}
                    value={lang}
                    options={[
                      { value: 'zh', label: t(lang, 'settings.langZh') },
                      { value: 'en', label: t(lang, 'settings.langEn') },
                    ]}
                    onChange={(value) => onChangeLang(value as Locale)}
                  />
                </div>
              </div>
            </section>

            <section aria-labelledby="prefs-workbench">
              <h2 id="prefs-workbench" className="settings-group-title" tabIndex={-1}>
                {t(lang, 'settings.secWorkbench')}
              </h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>{t(lang, 'settings.videoAutoCompact')}</span>
                  <PreferenceSwitch lang={lang} label={t(lang, 'settings.videoAutoCompact')} checked={videoAutoCompact}
                    onChange={onToggleVideoAutoCompact} />
                </div>
                <div className="ops-line">
                  <span>{t(lang, 'settings.leftCompact')}</span>
                  <PreferenceSwitch lang={lang} label={t(lang, 'settings.leftCompact')} checked={leftCompact} onChange={onToggleLeftCompact} />
                </div>
                <div className="ops-line">
                  <span>{t(lang, 'settings.showRightRail')}</span>
                  <PreferenceSwitch lang={lang} label={t(lang, 'settings.showRightRail')} checked={!rightCollapsed}
                    onChange={(visible) => onToggleRightCollapsed(!visible)} />
                </div>
              </div>
            </section>

            <section aria-labelledby="prefs-defaults">
              <h2 id="prefs-defaults" className="settings-group-title" tabIndex={-1}>
                {t(lang, 'settings.secDefaults')}
              </h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>{t(lang, 'settings.defaultAspect')}</span>
                  <DarkroomSelect
                    ariaLabel={t(lang, 'settings.defaultAspect')}
                    value={defaultAspect}
                    options={[
                      { value: '16:9', label: t(lang, 'settings.aspect16_9') },
                      { value: '9:16', label: t(lang, 'settings.aspect9_16') },
                      { value: '2.39:1', label: t(lang, 'settings.aspect239') },
                    ]}
                    onChange={(value) => {
                      setDefaultAspect(value);
                      writeLocalPref(ASPECT_KEY, value);
                    }}
                  />
                </div>
                <div className="ops-line">
                  <span>{t(lang, 'settings.defaultFps')}</span>
                  <DarkroomSelect
                    ariaLabel={t(lang, 'settings.defaultFps')}
                    value={defaultFps}
                    options={[
                      { value: '24', label: t(lang, 'settings.fps24') },
                      { value: '25', label: t(lang, 'settings.fps25') },
                      { value: '30', label: t(lang, 'settings.fps30') },
                      { value: '60', label: t(lang, 'settings.fps60') },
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
              <h2 id="prefs-shortcuts" className="settings-group-title" tabIndex={-1}>
                {t(lang, 'settings.secShortcuts')}
              </h2>
              <div className="shortcut-grid">
                {shortcuts.map(([label, key]) => (
                  <div key={label} className="shortcut-row">
                    <span>{label}</span>
                    <kbd className="kbd-chip">{key}</kbd>
                  </div>
                ))}
              </div>
            </section>

            <section aria-labelledby="prefs-system">
              <h2 id="prefs-system" className="settings-group-title" tabIndex={-1}>
                {t(lang, 'settings.secSystem')}
              </h2>
              <div className="settings-group">
                <div className="ops-line">
                  <span>{t(lang, 'settings.runtimeEnv')}</span>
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
                      ? t(lang, 'settings.statusConnected')
                      : effectiveStatus === 'connecting'
                        ? t(lang, 'settings.statusConnecting')
                        : effectiveStatus === 'error'
                          ? t(lang, 'settings.statusError')
                          : t(lang, 'settings.statusPreview')}
                  </span>
                </div>
                <div className="ops-line">
                  <span>{t(lang, 'settings.bridgeMode')}</span>
                  <span className="dim">
                    {bridgeMode.mode === 'tauri'
                      ? effectiveStatus === 'connected'
                        ? t(lang, 'settings.bridgeConnected')
                        : effectiveStatus === 'error'
                          ? `${t(lang, 'settings.bridgeError')}: ${bridgeError ?? ''}`
                          : t(lang, 'settings.bridgeWaiting')
                      : t(lang, 'settings.bridgePreview')}
                  </span>
                </div>
                <button type="button" className="ops-line" onClick={onOpenRightHistory}>
                  <span>{t(lang, 'settings.localCache')} <span className="dim num">{cacheBytes} MB</span></span>
                  <span className="status-chip">{t(lang, 'settings.openHistoryCleanup')} <NavForwardIcon /></span>
                </button>
              </div>
            </section>
          </div>
        </div>
      </div>
    </section>
  );
}
