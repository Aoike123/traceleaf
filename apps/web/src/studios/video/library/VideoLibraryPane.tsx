/**
 * Video Library Contact Sheet (`片库`):
 * Category filter (`全部 | 版式模板 | 音色资产`), search, 16:10 contact sheet cards,
 * WebAudio timbre audition, detail drawer, and `放入当前画布` / `设为默认音色`.
 */
import { useMemo, useState } from 'react';
import type { VideoLibraryAsset, VoiceTimbreId } from '../../../contracts/video-studio.ts';

export interface VideoLibraryPaneProps {
  assets: VideoLibraryAsset[];
  defaultTimbreId: VoiceTimbreId | null;
  onPlaceAsset: (asset: VideoLibraryAsset) => void;
  onSetDefaultTimbre: (timbreId: VoiceTimbreId, label: string) => void;
}

function playTimbreAudition(timbreId?: VoiceTimbreId) {
  if (typeof window === 'undefined') return;
  const Ctx =
    window.AudioContext ||
    (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
  if (!Ctx) return;
  const ac = new Ctx();
  const osc = ac.createOscillator();
  const gain = ac.createGain();
  const seed = timbreId ? timbreId.charCodeAt(2) : 96;
  osc.type = 'sine';
  osc.frequency.value = 175 + (seed % 7) * 26;
  gain.gain.setValueAtTime(0.001, ac.currentTime);
  gain.gain.exponentialRampToValueAtTime(0.14, ac.currentTime + 0.05);
  gain.gain.exponentialRampToValueAtTime(0.001, ac.currentTime + 1.1);
  osc.connect(gain);
  gain.connect(ac.destination);
  osc.start();
  osc.stop(ac.currentTime + 1.15);
  window.setTimeout(() => {
    void ac.close().catch(() => {});
  }, 1300);
}

export function VideoLibraryPane({
  assets,
  defaultTimbreId,
  onPlaceAsset,
  onSetDefaultTimbre,
}: VideoLibraryPaneProps) {
  const [category, setCategory] = useState<'all' | 'template' | 'timbre'>('all');
  const [query, setQuery] = useState('');
  const [selectedId, setSelectedId] = useState<string | null>(assets[0]?.id ?? null);
  const [auditioningId, setAuditioningId] = useState<string | null>(null);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return assets.filter((item) => {
      if (category !== 'all' && item.category !== category) return false;
      if (!q) return true;
      return (
        item.title.toLowerCase().includes(q) ||
        item.subtitle.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q) ||
        item.tags.some((t) => t.toLowerCase().includes(q))
      );
    });
  }, [assets, category, query]);

  const selected = useMemo(
    () => filtered.find((a) => a.id === selectedId) ?? filtered[0] ?? null,
    [filtered, selectedId],
  );

  const handleAudition = (item: VideoLibraryAsset) => {
    setAuditioningId(item.id);
    playTimbreAudition(item.timbreId);
    window.setTimeout(() => {
      setAuditioningId((cur) => (cur === item.id ? null : cur));
    }, 1150);
  };

  return (
    <div className="vw-lib-root">
      <div className="vw-lib-bar">
        <div className="vw-topbar-seg" role="tablist" aria-label="片库分类">
          {(
            [
              ['all', '全部'],
              ['template', '版式模板'],
              ['timbre', '音色资产'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={category === id}
              className={`vw-topbar-seg-btn${category === id ? ' is-active' : ''}`}
              onClick={() => setCategory(id)}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="vw-search-bar" style={{ margin: 0, width: 240 }}>
          <input
            type="search"
            value={query}
            placeholder="搜索板式、音色或标签…"
            aria-label="搜索片库"
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
      </div>

      <div className="vw-lib-body">
        <div className="vw-lib-grid-wrap">
          {filtered.length === 0 ? (
            <div style={{ padding: 36, textAlign: 'center', color: 'var(--vw-text-3)' }}>
              当前条件下暂无匹配片库条目
            </div>
          ) : (
            <div className="vw-lib-grid">
              {filtered.map((item) => {
                const isSel = selected?.id === item.id;
                const isDefaultTimbre =
                  item.category === 'timbre' && item.timbreId && item.timbreId === defaultTimbreId;
                const [bg, accent] = item.previewColors ?? ['#0A0B0E', '#E59A38'];

                return (
                  <div
                    key={item.id}
                    className={`vw-lib-card${isSel ? ' is-selected' : ''}`}
                    onClick={() => setSelectedId(item.id)}
                  >
                    <div
                      className="vw-lib-cover"
                      style={{
                        background: `radial-gradient(circle at 50% 42%, ${accent}33 0%, ${bg} 76%)`,
                      }}
                    >
                      {item.category === 'timbre' ? (
                        <div className="vw-wave" style={{ width: '74%', height: 32 }} aria-hidden="true">
                          {[0.4, 0.78, 0.52, 0.92, 0.64, 0.45, 0.85, 0.68, 0.5, 0.88, 0.6, 0.42].map(
                            (v, i) => (
                              <i
                                key={i}
                                className={auditioningId === item.id || i < 7 ? 'is-played' : ''}
                                style={{ height: `${Math.round(v * 100)}%` }}
                              />
                            ),
                          )}
                        </div>
                      ) : (
                        <div
                          style={{
                            width: '72%',
                            height: '62%',
                            borderRadius: 'var(--vw-r)',
                            border: `1px solid ${accent}66`,
                            display: 'flex',
                            alignItems: 'center',
                            justifyContent: 'center',
                            color: 'var(--vw-text)',
                            fontSize: 12,
                            fontWeight: 500,
                            background: 'rgba(10, 11, 14, 0.55)',
                          }}
                        >
                          {item.aspect || '16:9'} 版式预览
                        </div>
                      )}

                      <span
                        className="vw-badge"
                        style={{ position: 'absolute', left: 10, top: 10 }}
                      >
                        {item.category === 'template' ? '版式模板' : '音色资产'}
                      </span>
                      {isDefaultTimbre && (
                        <span
                          className="vw-badge is-ok"
                          style={{ position: 'absolute', right: 10, top: 10 }}
                        >
                          当前默认
                        </span>
                      )}
                    </div>

                    <div style={{ padding: 12, display: 'flex', flexDirection: 'column', gap: 6 }}>
                      <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                        <strong style={{ fontSize: 13, fontWeight: 500 }}>{item.title}</strong>
                      </div>
                      <span style={{ fontSize: 11.5, color: 'var(--vw-text-3)' }}>
                        {item.subtitle}
                      </span>
                      <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap', marginTop: 2 }}>
                        {item.tags.map((tag) => (
                          <span key={tag} className="vw-badge" style={{ height: 18 }}>
                            {tag}
                          </span>
                        ))}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>

        {selected && (
          <aside className="vw-lib-drawer" aria-label="片库详情">
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <span className="vw-badge">
                {selected.category === 'template' ? '版式模板' : '音色资产'}
              </span>
              {selected.durationSec !== undefined && (
                <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                  {selected.durationSec}s
                </span>
              )}
            </div>

            <h3 style={{ margin: 0, fontSize: 15, fontWeight: 600 }}>{selected.title}</h3>
            <div style={{ fontSize: 12, color: 'var(--vw-text-3)' }}>{selected.subtitle}</div>
            <p style={{ margin: 0, fontSize: 12.5, lineHeight: '20px', color: 'var(--vw-text-2)' }}>
              {selected.description}
            </p>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 8, marginTop: 8 }}>
              {selected.category === 'timbre' && (
                <>
                  <button
                    type="button"
                    className="vw-btn"
                    onClick={() => handleAudition(selected)}
                  >
                    {auditioningId === selected.id ? '正在试听样音…' : '试听音色样音'}
                  </button>
                  {selected.timbreId && (
                    <button
                      type="button"
                      className="vw-btn vw-btn-primary"
                      onClick={() => onSetDefaultTimbre(selected.timbreId!, selected.title)}
                    >
                      设为默认音色
                    </button>
                  )}
                </>
              )}

              <button
                type="button"
                className="vw-btn vw-btn-primary"
                onClick={() => onPlaceAsset(selected)}
              >
                放入当前画布
              </button>
            </div>
          </aside>
        )}
      </div>
    </div>
  );
}
