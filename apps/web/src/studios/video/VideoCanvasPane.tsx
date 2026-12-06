/**
 * Video Studio node-graph canvas, asset drawer, zoom bar, and shot timeline.
 * Uses Map-indexed node and ResourceLease lookups for O(1) per-node rendering.
 */
import type { CSSProperties } from 'react';
import type { ResourceLease } from '../../contracts/os.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import type {
  VideoCanvasNode,
  VideoFixture,
  VideoProjectEntry,
} from '../../lib/workspace-fixtures.ts';
import { DrawerIcon, ZoomInIcon, ZoomOutIcon } from '../../shell/Icons.tsx';

export type VideoModeTab = 'canvas' | 'director' | 'library' | 'method';

const ZOOM_STEPS = [50, 63, 80, 100];

export interface VideoCanvasPaneProps {
  fixture: VideoFixture;
  project: VideoProjectEntry;
  focusedNode: VideoCanvasNode;
  nodeById: ReadonlyMap<string, VideoCanvasNode>;
  leaseByKey: ReadonlyMap<string, ResourceLease>;
  activeAssetId: string | null;
  drawerCollapsed: boolean;
  zoomPct: number;
  playhead: number;
  activeShotNodeId?: string;
  onSelectAsset: (id: string) => void;
  onToggleDrawer: () => void;
  onFocusNode: (node: VideoCanvasNode) => void;
  onChangeMode: (mode: VideoModeTab) => void;
  onChangeZoom: (pct: number) => void;
  onSeek: (sec: number) => void;
}

function nodeVisual(node: VideoCanvasNode): CSSProperties {
  switch (node.id) {
    case 'cover_ref':
      return { background: 'linear-gradient(135deg,#664319,#c88b3a 60%,#7a5321)' };
    case 'city_broll':
      return { background: 'linear-gradient(135deg,#16383e,#2e7c84 55%,#142a30)' };
    case 'silhouette':
      return {
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'center',
        gap: 8,
      };
    case 'script_final':
      return { padding: 10, display: 'flex', flexDirection: 'column', gap: 5 };
    case 'voice_over':
      return {
        padding: 10,
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'space-between',
        gap: 8,
      };
    case 'main_cut':
      return {
        background: '#07080a',
        display: 'flex',
        flexDirection: 'column',
        justifyContent: 'flex-end',
        padding: '8px 10px',
      };
    default:
      return {};
  }
}

function nodeBody(node: VideoCanvasNode, lease: ResourceLease | undefined, duration: number) {
  switch (node.id) {
    case 'cover_ref':
    case 'city_broll':
      return null;
    case 'silhouette':
      return (
        <>
          <div
            style={{
              width: 44,
              height: 44,
              borderRadius: '50%',
              border: '2px solid #2a2f39',
              borderTopColor: '#E59A38',
            }}
          />
          <span style={{ fontSize: 11, color: '#8b93a0' }}>人物剪影</span>
        </>
      );
    case 'script_final':
      return (
        <>
          <span style={{ fontSize: 11.5, fontWeight: 600, color: '#e8ecf2' }}>开场</span>
          <span style={{ fontSize: 11, color: '#9aa3b0', lineHeight: '16px' }}>
            今年的 AI 大事，从一场发布会说起。镜头：封面图摇推，字幕落在画面下三分之一。
          </span>
          <span className="num" style={{ marginTop: 'auto', fontSize: 10, color: '#6e7683' }}>
            349 字 · 文稿
          </span>
        </>
      );
    case 'voice_over':
      return (
        <>
          <svg viewBox="0 0 110 38" width="112" height="38" aria-hidden="true">
            <path
              d="M2 19v-4m6 8V11m6 14V9m6 18V7m6 15v-6m6 12V8m6 16V12m6 10V15m6 14V8m6 16V11m6 12V14m6 10V16m6 12V9m6 13v-4"
              stroke="#38A39D"
              strokeWidth="2"
              strokeLinecap="round"
              fill="none"
            />
          </svg>
          <span className="num" style={{ fontSize: 10.5, color: '#9aa3b0' }}>
            0:08
          </span>
        </>
      );
    case 'main_cut':
      return (
        <>
          {lease && (
            <span style={{ fontSize: 10, color: '#E59A38', marginBottom: 4 }}>
              租约 · {lease.holder_thread}
            </span>
          )}
          <div
            style={{
              display: 'flex',
              justifyContent: 'space-between',
              fontSize: 10.5,
              color: '#8b93a0',
            }}
            className="num"
          >
            <span>4 层 · 30 fps</span>
            <span>{formatTimecode(duration)}</span>
          </div>
        </>
      );
    default:
      return null;
  }
}

export function VideoCanvasPane({
  fixture,
  project,
  focusedNode,
  nodeById,
  leaseByKey,
  activeAssetId,
  drawerCollapsed,
  zoomPct,
  playhead,
  activeShotNodeId,
  onSelectAsset,
  onToggleDrawer,
  onFocusNode,
  onChangeMode,
  onChangeZoom,
  onSeek,
}: VideoCanvasPaneProps) {
  const zoomIndex = Math.max(0, ZOOM_STEPS.indexOf(zoomPct));

  return (
    <>
      <aside className={`vw-drawer ${drawerCollapsed ? 'is-collapsed' : ''}`}>
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            width: '100%',
          }}
        >
          {!drawerCollapsed && (
            <>
              <span style={{ fontSize: 12, fontWeight: 600, color: '#eef1f5' }}>文件</span>
              <span style={{ fontSize: 11, color: '#7e8590' }}>按内容 | 文件夹</span>
            </>
          )}
          <button
            type="button"
            className="icon-btn"
            onClick={onToggleDrawer}
            title={drawerCollapsed ? '展开素材抽屉' : '收拢素材抽屉'}
            aria-label="折叠或展开素材抽屉"
            aria-pressed={!drawerCollapsed}
          >
            <DrawerIcon />
          </button>
        </div>

        {!drawerCollapsed &&
          fixture.assetGroups.map((group) => (
            <div key={group.id}>
              <div className="vw-drawer-group">{group.label}</div>
              {group.assets.map((asset) => (
                <button
                  key={asset.id}
                  type="button"
                  className={`vw-asset-row ${activeAssetId === asset.id ? 'is-active' : ''}`}
                  onClick={() => onSelectAsset(asset.id)}
                >
                  <span>{asset.name}</span>
                  {asset.used && <span className="vw-used-tag">已用</span>}
                </button>
              ))}
            </div>
          ))}
      </aside>

      <div className="vw-edit-area">
        <div className="vw-canvas">
          <svg
            viewBox="0 0 820 760"
            width="100%"
            height="100%"
            preserveAspectRatio="none"
            style={{
              position: 'absolute',
              inset: 0,
              pointerEvents: 'none',
              transform: `scale(${zoomPct / 100})`,
              transformOrigin: '0 0',
            }}
          >
            {fixture.curves.map((curve) => (
              <path
                key={curve.id}
                d={curve.d}
                fill="none"
                stroke={curve.muted ? 'rgba(255,255,255,0.28)' : '#38A39D'}
                strokeWidth={curve.muted ? 1.3 : 1.4}
                strokeDasharray={curve.muted ? '3 4' : '4 4'}
              />
            ))}
          </svg>

          <div
            style={{
              position: 'absolute',
              inset: 0,
              transform: `scale(${zoomPct / 100})`,
              transformOrigin: '0 0',
            }}
          >
            {fixture.nodes.map((node) => {
              const isFocused = node.id === focusedNode.id;
              const lease = leaseByKey.get(`video:node:${node.sceneNodeId ?? node.id}`);
              return (
                <div key={node.id}>
                  <div
                    className="vw-node-lbl"
                    style={{
                      left: node.x,
                      top: node.y - 22,
                      color: node.labelColor,
                    }}
                  >
                    {node.label}
                    {node.badge && <span className="vw-badge-ref">{node.badge}</span>}
                  </div>
                  <button
                    type="button"
                    className={`vw-node ${isFocused ? 'is-focused' : ''}`}
                    style={{
                      left: node.x,
                      top: node.y,
                      width: node.w,
                      height: node.h,
                      ...nodeVisual(node),
                    }}
                    onClick={() => onFocusNode(node)}
                    aria-pressed={isFocused}
                    title={node.summary}
                  >
                    {nodeBody(node, lease, project.durationSec)}
                  </button>
                </div>
              );
            })}
          </div>

          <div className="vw-float-bar">
            <button type="button" onClick={() => onChangeMode('director')}>
              监看
            </button>
            <span style={{ opacity: 0.3 }}>|</span>
            <button type="button" onClick={() => onChangeMode('library')}>
              浏览素材
            </button>
            <span style={{ opacity: 0.3 }}>|</span>
            <button
              type="button"
              onClick={() => onChangeZoom(ZOOM_STEPS[(zoomIndex + 1) % ZOOM_STEPS.length])}
              title="缩放画布"
            >
              <span className="num">{zoomPct}%</span>
            </button>
            <span style={{ opacity: 0.3 }}>|</span>
            <button
              type="button"
              onClick={() => onChangeZoom(ZOOM_STEPS[Math.max(0, zoomIndex - 1)])}
              aria-label="缩小"
              title="缩小"
            >
              <ZoomOutIcon />
            </button>
            <button
              type="button"
              onClick={() =>
                onChangeZoom(ZOOM_STEPS[Math.min(ZOOM_STEPS.length - 1, zoomIndex + 1)])
              }
              aria-label="放大"
              title="放大"
            >
              <ZoomInIcon />
            </button>
          </div>
        </div>

        <div className="vw-timeline">
          <label>
            镜头时间线 <span className="num">{formatTimecode(playhead)}</span>
            <input
              type="range"
              min={0}
              max={project.durationSec}
              step={0.1}
              value={playhead}
              onChange={(e) => onSeek(Number(e.target.value))}
            />
          </label>
          <div className="vw-shot-track">
            {project.shots.map((s) => (
              <button
                key={s.node_id}
                aria-pressed={s.node_id === activeShotNodeId}
                style={{ flexGrow: s.duration_sec }}
                onClick={() => onSeek(s.start_sec)}
              >
                {nodeById.get(s.node_id)?.label} · {s.duration_sec}s
              </button>
            ))}
          </div>
        </div>
      </div>
    </>
  );
}
