import { useCallback, useEffect, useState } from 'react';
import type { CSSProperties } from 'react';
import type { MethodVersion, PlaybookRun, ResolvedRoleBinding, ResourceLease, UnifiedMethod } from '../../contracts/os.ts';
import { cancelQueuedRender, enqueueRender, evaluateQaGate, listRenderJobs } from '../../lib/bridge.ts';
import { useBridgeAction, useBridgeQuery } from '../../lib/use-playbooks.ts';
import { LegacyAssetsPanel } from '../../stages/PlaybookPanels.tsx';
import { PlaybookSteps } from '../../shell/PlaybookSteps.tsx';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import type {
  VideoCanvasNode,
  VideoFixture,
  VideoProjectEntry,
} from '../../lib/workspace-fixtures.ts';
import { DrawerIcon, ExportIcon, ZoomInIcon, ZoomOutIcon } from '../../shell/Icons.tsx';

export type VideoModeTab = 'canvas' | 'director' | 'library' | 'method';

export interface VideoStudioStageProps {
  fixture: VideoFixture;
  project: VideoProjectEntry;
  mode: VideoModeTab;
  focusedNodeId: string;
  zoomPct: number;
  drawerCollapsed: boolean;
  frozen: boolean;
  run?: PlaybookRun;
  method?: UnifiedMethod;
  version?: MethodVersion;
  bindings?: Record<string, ResolvedRoleBinding>;
  playbookError?: string;
  leases: ResourceLease[];
  onChangeMode: (mode: VideoModeTab) => void;
  onFocusNode: (node: VideoCanvasNode) => void;
  onChangeZoom: (pct: number) => void;
  onToggleDrawer: () => void;
}

const ZOOM_STEPS = [50, 63, 80, 100];

export function VideoStudioStage({
  fixture,
  project,
  mode,
  focusedNodeId,
  zoomPct,
  drawerCollapsed,
  frozen, run, method, version, bindings, playbookError,
  leases,
  onChangeMode,
  onFocusNode,
  onChangeZoom,
  onToggleDrawer,
}: VideoStudioStageProps) {
  const [activeAssetId, setActiveAssetId] = useState<string | null>(null);
  const [usedOnly, setUsedOnly] = useState(false);
  const [playhead, setPlayhead] = useState(Math.min(fixture.playheadSec, project.durationSec));
  const [playing, setPlaying] = useState(false);
  const [revision, setRevision] = useState(0);
  const workspaceId = run?.workspace_id ?? project.id;
  const readQueue = useCallback(() => listRenderJobs(workspaceId), [workspaceId]);
  const queue = useBridgeQuery(readQueue, revision);
  const action = useBridgeAction();
  const jobs = queue.data?.jobs ?? [];
  const renderLimit = queue.data?.limit ?? 0;
  const renderActive = jobs.filter((j) => j.state === 'running').length;
  const renderQueued = jobs.filter((j) => j.state === 'queued').length;
  const exportBlocked = renderActive >= renderLimit;
  const exportProject = () => action.run(async () => {
    await enqueueRender(project.id, workspaceId);
    setRevision((n) => n + 1);
    onChangeMode('director');
  });
  useEffect(() => {
    if (!renderActive && !renderQueued) return;
    const timer = window.setTimeout(() => setRevision((n) => n + 1), 1000);
    return () => window.clearTimeout(timer);
  }, [queue.data, renderActive, renderQueued]);
  useEffect(() => {
    if (!playing || mode !== 'director') return;
    const timer = window.setInterval(() => setPlayhead((s) => Math.min(s + 0.25, project.durationSec)), 250);
    return () => window.clearInterval(timer);
  }, [playing, mode, project.durationSec]);
  useEffect(() => {
    if (playhead >= project.durationSec || mode !== 'director') setPlaying(false);
  }, [mode, playhead, project.durationSec]);
  const focusedNode = fixture.nodes.find((n) => n.id === focusedNodeId) ?? fixture.nodes[0];
  const shot = project.shots.find((s) => playhead < s.start_sec + s.duration_sec) ?? project.shots.at(-1);
  const monitorShot = fixture.nodes.find((n) => n.id === shot?.node_id);
  const seek = (value: number) => {
    setPlayhead(value);
    const at = project.shots.find((s) => value < s.start_sec + s.duration_sec) ?? project.shots.at(-1);
    const node = fixture.nodes.find((n) => n.id === at?.node_id);
    if (node) onFocusNode(node);
  };
  const zoomIndex = Math.max(0, ZOOM_STEPS.indexOf(zoomPct));

  return (
    <section className="space-view">
      <div className="vw-shell">
        <header className="vw-topbar">
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <span style={{ fontSize: 13, fontWeight: 600, color: '#eef1f5' }}>{project.label}</span>
            <span style={{ fontSize: 11, color: '#7e8590' }}>{project.subtitle}</span>
          </div>

          <div className="vw-mode-tabs" role="tablist">
            {(
              [
                ['canvas', '画布'],
                ['director', '导演台'],
                ['library', '片库'],
                ['method', '做法'],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                role="tab"
                className={`vw-mode-tab ${mode === id ? 'is-active' : ''}`}
                aria-selected={mode === id}
                onClick={() => onChangeMode(id)}
              >
                {label}
              </button>
            ))}
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <span className="num" style={{ fontSize: 11.5, color: '#aeb6c2' }}>
              成片 {formatTimecode(playhead)} / {formatTimecode(project.durationSec)}
            </span>
            <button
              type="button"
              className="vw-export-btn"
              disabled={action.busy || frozen || !queue.data}
              onClick={exportProject}
              title={
                exportBlocked
                  ? `渲染信号量已满 ${renderActive}/${renderLimit}，点击进入排队`
                  : '导出成片'
              }
            >
              <ExportIcon />
              <span>
                {frozen ? '账号已熔断' : exportBlocked
                  ? `排队导出 · ${renderQueued}`
                  : `导出成片 · ${renderActive}/${renderLimit}`}
              </span>
            </button>
          </div>
        </header>

        {(action.error || queue.error) && <p className="vw-notice" role="alert">{action.error || queue.error}</p>}
        <div className="vw-body">
          {mode === 'canvas' && (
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
                          onClick={() => setActiveAssetId(asset.id)}
                        >
                          <span>{asset.name}</span>
                          {asset.used && <span className="vw-used-tag">已用</span>}
                        </button>
                      ))}
                    </div>
                  ))}
              </aside>

              <div className="vw-edit-area"><div className="vw-canvas">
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
                          {nodeBody(node, leases, project.durationSec)}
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
                <label>镜头时间线 <span className="num">{formatTimecode(playhead)}</span>
                  <input type="range" min={0} max={project.durationSec} step={0.1} value={playhead} onChange={(e) => seek(Number(e.target.value))} />
                </label>
                <div className="vw-shot-track">{project.shots.map((s) => <button key={s.node_id}
                  aria-pressed={s.node_id === shot?.node_id} style={{ flexGrow: s.duration_sec }}
                  onClick={() => seek(s.start_sec)}>{fixture.nodes.find((n) => n.id === s.node_id)?.label} · {s.duration_sec}s</button>)}</div>
              </div></div>
            </>
          )}

          {mode === 'director' && (
            <div className="vw-pane">
              <h3 className="section-title">导演台</h3>
              <div
                style={{
                  background: 'var(--vw-monitor)',
                  border: '1px solid rgba(255,255,255,0.1)',
                  borderRadius: 8,
                  aspectRatio: '16 / 9',
                  maxWidth: 640,
                  display: 'flex',
                  flexDirection: 'column',
                  justifyContent: 'space-between',
                  padding: 14,
                }}
              >
                <div
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    fontSize: 11,
                    color: '#9ea7b5',
                  }}
                  className="num"
                >
                  <span>D65 MONITOR · 1920×1080 @ 60fps</span>
                  <span>{monitorShot?.label}</span>
                </div>
                <div style={{ textAlign: 'center', fontSize: 12, color: '#cfd5de' }}>
                  {monitorShot?.summary}
                </div>
                <div
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    fontSize: 11.5,
                    color: '#9ea7b5',
                  }}
                  className="num"
                >
                  <span>
                    {formatTimecode(playhead)} / {formatTimecode(project.durationSec)}
                  </span>
                  <button className="btn-xs" aria-pressed={playing} onClick={() => {
                    if (playhead >= project.durationSec) setPlayhead(0);
                    setPlaying(!playing);
                  }}>{playing ? '暂停监看' : '播放监看'}</button>
                </div>
              </div>
              <div className="ops-line"><h3 className="section-title">渲染队列</h3><span className="num">运行 {renderActive}/{renderLimit} · 排队 {renderQueued}</span></div>
              <ul className="plain-list">{jobs.filter((j) => j.project_id === project.id).map((j) => <li key={j.id}>
                <span>成片导出 · <span className="mono">{j.id.slice(0, 8)}</span></span>
                <span>{{ running: '渲染中', queued: '排队中', completed: '已完成', cancelled: '已撤销', failed: '失败' }[j.state]}</span>
                {j.cancellable && <button className="btn-xs" disabled={action.busy} onClick={() => action.run(async () => {
                  await cancelQueuedRender(j.id); setRevision((n) => n + 1);
                })}>撤销排队</button>}
              </li>)}</ul>
              {!jobs.some((j) => j.project_id === project.id) && <small>本项目暂无导出任务</small>}
            </div>
          )}

          {mode === 'library' && (
            <div className="vw-pane">
              <div className="ops-line"><h3 className="section-title">项目片库</h3>
                <label><input type="checkbox" checked={usedOnly} onChange={(e) => setUsedOnly(e.target.checked)} /> 仅看已用</label></div>
              <ul className="plain-list">
                {fixture.assetGroups.flatMap((g) =>
                  g.assets.filter((a) => !usedOnly || a.used).map((a) => {
                    const node = fixture.nodes.find((n) => n.label === a.name);
                    return <li key={a.id}><span>{a.name}<small>{g.label} · {a.used ? '已用' : '未用'}</small></span>
                      {node && <button className="btn-xs" onClick={() => { setActiveAssetId(a.id); onFocusNode(node); onChangeMode('canvas'); }}>在画布查看</button>}</li>;
                  }),
                )}
              </ul><LegacyAssetsPanel readOnly />
            </div>
          )}

          {mode === 'method' && (
            <div className="vw-pane">
              {method && version && run ? <>
                <h3 className="section-title">{method.title} · v{version.version}</h3>
                <PlaybookSteps version={version} bindings={bindings} activeStep={run.step_id} />
                <QaReport projectId={project.id} methodId={method.id} version={version.version} />
              </> : <p>项目尚无绑定做法</p>}
              {playbookError && <p role="alert">{playbookError}</p>}
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

function QaReport({ projectId, methodId, version }: { projectId: string; methodId: string; version: number }) {
  const [revision, setRevision] = useState(0);
  const read = useCallback(() => evaluateQaGate(projectId, methodId, version), [projectId, methodId, version]);
  const { data, error } = useBridgeQuery(read, revision);
  return <section className="ops-section">
    <div className="ops-line"><h3 className="section-title">Auto-QA 成片质检</h3>
      <button className="btn-xs" onClick={() => setRevision((n) => n + 1)}>重新评估</button></div>
    {data && <><div className="ops-line"><strong>{data.score} / 100 · 阈值 {data.threshold}</strong>
      <span>{data.decision === 'needs_review' ? '待人工复核' : '等待发布审批'}</span></div>
      <ul className="plain-list">{data.rubric.map((r) => <li key={r.label}>
        <div>{r.label}<small>{r.detail}</small></div><span className="num">{r.score} / {r.maximum} · {r.passed ? '通过' : '未通过'}</span>
      </li>)}</ul></>}
    {error && <p role="alert">{error}</p>}
  </section>;
}

function nodeVisual(node: VideoCanvasNode): CSSProperties {
  switch (node.id) {
    case 'cover_ref':
      return {
        background: 'linear-gradient(135deg,#664319,#c88b3a 60%,#7a5321)',
      };
    case 'city_broll':
      return {
        background: 'linear-gradient(135deg,#16383e,#2e7c84 55%,#142a30)',
      };
    case 'silhouette':
      return {
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'center',
        gap: 8,
      };
    case 'script_final':
      return {
        padding: 10,
        display: 'flex',
        flexDirection: 'column',
        gap: 5,
      };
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

function nodeBody(node: VideoCanvasNode, leases: ResourceLease[], duration: number) {
  const lease = leases.find((l) => l.lease_key === `video:node:${node.sceneNodeId ?? node.id}`);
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
