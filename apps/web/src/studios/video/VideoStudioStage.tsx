import { Clapperboard, Film, Lock, Pause, Play, Radio, Upload } from 'lucide-react';
import { useState } from 'react';
import type { ResourceLease, VideoSceneNode, WorkspaceRecord } from '../../contracts/os.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import { DRIVER_IDS } from '../../lib/preview-data.ts';

interface VideoStudioStageProps {
  workspace: WorkspaceRecord | undefined;
  sceneNodes: VideoSceneNode[];
  leases: ResourceLease[];
  focusedNodeId: string | null;
  renderLimit: number;
  renderActive: number;
  renderQueued: number;
  onFocusNode: (node: VideoSceneNode) => void;
  onTriggerExport: () => void;
}

type VideoTab = 'canvas' | 'director' | 'voice' | 'assets';

export function VideoStudioStage({
  workspace,
  sceneNodes,
  leases,
  focusedNodeId,
  renderLimit,
  renderActive,
  renderQueued,
  onFocusNode,
  onTriggerExport,
}: VideoStudioStageProps) {
  const [tab, setTab] = useState<VideoTab>('director');
  const [playing, setPlaying] = useState(false);
  const [playheadSec, setPlayheadSec] = useState(14.6);

  const focusedNode = sceneNodes.find((n) => n.id === focusedNodeId) ?? sceneNodes[0];

  return (
    <div className="stage-scroll">
      {/* Header Strip */}
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 12,
          flexWrap: 'wrap',
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <Film size={16} strokeWidth={1.6} style={{ color: 'var(--vw-sel-2)' }} />
          <div>
            <div style={{ fontSize: 15, fontWeight: 600 }}>
              Video Studio · {workspace?.display_name ?? '未挂载工作区'}
            </div>
            <div className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              {workspace?.root_path ?? '—'} · 纯净项目目录（零 .meridian / .vw）
            </div>
          </div>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <span className="chip mono" title="Remotion 独立渲染信号量限流池">
            Remotion 队列 {renderActive}/{renderLimit} 活跃 · 排队 {renderQueued}
          </span>
          <button type="button" className="btn btn-final-cta" onClick={onTriggerExport}>
            <Upload size={13} />
            <span>导出成片 MP4</span>
          </button>
        </div>
      </div>

      {/* Mode Switcher */}
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <div style={{ display: 'flex', gap: 6 }}>
          {(
            [
              ['canvas', '画布节点'],
              ['director', '导演台 · 60fps 监看'],
              ['voice', '逐句配音'],
              ['assets', '参考资产与 8 组驱动'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className={`btn ${tab === id ? 'btn-primary' : 'btn-secondary'}`}
              onClick={() => setTab(id)}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="chip mono">
          活跃写租约 {leases.filter((l) => l.studio_id === 'video').length}
        </div>
      </div>

      {/* Constant #0A0B0E Picture Monitor + Specimen Cards */}
      {(tab === 'director' || tab === 'canvas') && (
        <div className="grid-2" style={{ gridTemplateColumns: '1.35fr 1fr' }}>
          <div className="card-specimen" style={{ padding: 10 }}>
            <div
              style={{
                background: 'var(--vw-monitor)',
                borderRadius: 'var(--vw-r)',
                border: '1px solid var(--vw-line)',
                aspectRatio: '16 / 9',
                display: 'flex',
                flexDirection: 'column',
                justifyContent: 'space-between',
                padding: 12,
                color: '#ECEEEB',
              }}
            >
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <span className="mono" style={{ fontSize: 11, color: '#9EA6B2' }}>
                  D65 MONITOR · 1920x1080 @ 60fps
                </span>
                <span className="mono" style={{ fontSize: 11, color: '#E59A38' }}>
                  {focusedNode ? focusedNode.id : 'main'}
                </span>
              </div>

              <div style={{ textAlign: 'center' }}>
                <Clapperboard size={28} strokeWidth={1.3} style={{ color: '#9EA6B2', marginBottom: 6 }} />
                <div style={{ fontSize: 13, fontWeight: 500 }}>
                  {focusedNode?.label ?? '60fps Remotion 实时预览'}
                </div>
                <div className="mono" style={{ fontSize: 11, color: '#828B99', marginTop: 4 }}>
                  节点状态：{focusedNode?.status ?? 'ready'} · 由 Rust studio-video-bridge 调度
                </div>
              </div>

              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
                <span className="mono" style={{ fontSize: 12 }}>
                  {formatTimecode(playheadSec)} / {formatTimecode(60)}
                </span>
                <span className="mono" style={{ fontSize: 11, color: '#38A39D' }}>
                  {playing ? 'PLAYING' : 'PAUSED'}
                </span>
              </div>
            </div>

            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                gap: 10,
                marginTop: 10,
              }}
            >
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => setPlaying((p) => !p)}
              >
                {playing ? <Pause size={13} /> : <Play size={13} />}
                <span>{playing ? '暂停' : '试看'}</span>
              </button>
              <input
                type="range"
                min={0}
                max={60}
                step={0.1}
                value={playheadSec}
                onChange={(e) => setPlayheadSec(Number(e.target.value))}
                style={{ flex: 1, accentColor: '#E59A38' }}
                aria-label="时间线播放头"
              />
              <span className="mono" style={{ fontSize: 12, minWidth: 58, textAlign: 'right' }}>
                {formatTimecode(playheadSec)}
              </span>
            </div>
          </div>

          {/* Spatial Specimen / Node Cards with 1.5px tungsten amber reticle */}
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div className="panel-title">并发节点卡片（点击锁定右侧指挥流焦点）</div>
            {sceneNodes.map((node) => {
              const isFocused = focusedNode?.id === node.id;
              const lease = leases.find((l) => l.lease_key === `video:node:${node.id}`);
              return (
                <button
                  key={node.id}
                  type="button"
                  onClick={() => onFocusNode(node)}
                  className={`card-specimen ${isFocused ? 'focused' : ''}`}
                  style={{
                    textAlign: 'left',
                    cursor: 'pointer',
                    padding: '9px 11px',
                    display: 'flex',
                    flexDirection: 'column',
                    gap: 4,
                  }}
                >
                  <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                    <span style={{ fontWeight: 500, fontSize: 12 }}>{node.label}</span>
                    <span
                      className={`chip ${
                        node.status === 'dirty'
                          ? 'chip-err'
                          : node.status === 'locked'
                            ? 'chip-amber'
                            : 'chip-ok'
                      }`}
                      style={{ height: 18, fontSize: 10 }}
                    >
                      {node.status === 'locked' && <Lock size={9} />}
                      {node.status}
                    </span>
                  </div>
                  <div
                    className="mono"
                    style={{
                      display: 'flex',
                      justifyContent: 'space-between',
                      fontSize: 11,
                      color: 'var(--vw-text-3)',
                    }}
                  >
                    <span>
                      T{node.track} · {formatTimecode(node.start_sec)} –{' '}
                      {formatTimecode(node.start_sec + node.duration_sec)}
                    </span>
                    {lease && (
                      <span style={{ color: 'var(--vw-sel-2)' }}>租约: {lease.holder_thread}</span>
                    )}
                  </div>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {/* Multi-Track Timeline Strip */}
      {(tab === 'director' || tab === 'canvas') && (
        <div className="card-specimen">
          <div style={{ display: 'flex', justifyContent: 'space-between', marginBottom: 8 }}>
            <span className="panel-title">多轨时间线 · 兄弟节点并发安全编辑</span>
            <span className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              总时长 {formatTimecode(60)}
            </span>
          </div>
          {[1, 2, 3].map((trackNum) => {
            const trackNodes = sceneNodes.filter((n) => n.track === trackNum);
            return (
              <div
                key={trackNum}
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  gap: 8,
                  padding: '6px 0',
                  borderTop: '1px solid var(--vw-line-1)',
                }}
              >
                <span className="mono" style={{ width: 32, fontSize: 11, color: 'var(--vw-text-3)' }}>
                  T{trackNum}
                </span>
                <div
                  style={{
                    position: 'relative',
                    flex: 1,
                    height: 28,
                    background: 'var(--vw-strip)',
                    borderRadius: 'var(--vw-r-sm)',
                    overflow: 'hidden',
                  }}
                >
                  {trackNodes.map((node) => {
                    const leftPct = (node.start_sec / 60) * 100;
                    const widthPct = Math.max(8, (node.duration_sec / 60) * 100);
                    const isFocused = focusedNode?.id === node.id;
                    return (
                      <button
                        key={node.id}
                        type="button"
                        onClick={() => onFocusNode(node)}
                        title={node.label}
                        style={{
                          position: 'absolute',
                          left: `${leftPct}%`,
                          width: `${widthPct}%`,
                          top: 2,
                          bottom: 2,
                          borderRadius: 'var(--vw-r-sm)',
                          border: isFocused
                            ? '1.5px solid var(--vw-sel)'
                            : '1px solid var(--vw-control-bd)',
                          background:
                            node.status === 'dirty'
                              ? 'var(--vw-err-weak)'
                              : node.status === 'locked'
                                ? 'var(--vw-sel-weak)'
                                : 'var(--vw-ink-bg)',
                          color: 'var(--vw-text)',
                          fontSize: 11,
                          padding: '0 6px',
                          overflow: 'hidden',
                          textOverflow: 'ellipsis',
                          whiteSpace: 'nowrap',
                          cursor: 'pointer',
                        }}
                      >
                        {node.label}
                      </button>
                    );
                  })}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {tab === 'voice' && (
        <div className="card-specimen">
          <div className="panel-title" style={{ marginBottom: 8 }}>
            逐句配音与零样本音色桥接（MiniMax Speech-02）
          </div>
          <table className="data-table">
            <thead>
              <tr>
                <th>句序</th>
                <th>文本台词</th>
                <th>音色</th>
                <th>句尾停顿</th>
                <th>状态</th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <td className="mono">#01</td>
                <td>每一条视频背后，都是一支可审计、可并行的专业团队。</td>
                <td className="mono">timbre_anchor_male_01</td>
                <td className="mono">0.25s</td>
                <td>
                  <span className="chip chip-ok">ready</span>
                </td>
              </tr>
              <tr>
                <td className="mono">#02</td>
                <td>Meridian 让算力池、剪辑与代码工作区在同一暗房里协同推进。</td>
                <td className="mono">timbre_anchor_male_01</td>
                <td className="mono">0.30s</td>
                <td>
                  <span className="chip chip-amber">租约合成中</span>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      )}

      {tab === 'assets' && (
        <div className="card-specimen">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 10 }}>
            <span className="panel-title">已迁入 `workers/video-node` 的 8 组纯领域协议驱动</span>
            <span className="chip chip-ok">
              <Radio size={11} />
              <span>零 DSH 依赖</span>
            </span>
          </div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
            {DRIVER_IDS.map((id) => (
              <div key={id} className="chip mono" style={{ height: 26 }}>
                {id}
              </div>
            ))}
          </div>
          <div style={{ marginTop: 10, fontSize: 12, color: 'var(--vw-text-2)' }}>
            可选兼容导入：Rust 启动后可通过 `legacy/scan_home` 只读扫描 `~/.video-workbench` 的
            161 项动效参考资产与做法库导入 Meridian。
          </div>
        </div>
      )}
    </div>
  );
}
