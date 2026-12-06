/**
 * Video Studio stage shell: top bar, mode switch (canvas/director/library/method),
 * Remotion queue polling, and playhead sync. Intentionally omits any bottom composer.
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import type {
  MethodVersion,
  PlaybookRun,
  RenderJob,
  ResolvedRoleBinding,
  ResourceLease,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { cancelQueuedRender, enqueueRender, listRenderJobs } from '../../lib/bridge.ts';
import { useBridgeAction, useBridgeQuery } from '../../lib/use-playbooks.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import type {
  VideoCanvasNode,
  VideoFixture,
  VideoProjectEntry,
} from '../../lib/workspace-fixtures.ts';
import { ExportIcon } from '../../shell/Icons.tsx';
import { VideoCanvasPane, type VideoModeTab } from './VideoCanvasPane.tsx';
import { VideoDirectorPane } from './VideoDirectorPane.tsx';
import { VideoLibraryPane, VideoMethodPane } from './VideoLibraryAndMethodPanes.tsx';

export type { VideoModeTab };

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

export function VideoStudioStage({
  fixture,
  project,
  mode,
  focusedNodeId,
  zoomPct,
  drawerCollapsed,
  frozen,
  run,
  method,
  version,
  bindings,
  playbookError,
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

  const { renderActive, renderQueued, projectJobs } = useMemo(() => {
    let active = 0;
    let queued = 0;
    const filtered: RenderJob[] = [];
    for (const j of jobs) {
      if (j.state === 'running') active += 1;
      else if (j.state === 'queued') queued += 1;
      if (j.project_id === project.id) filtered.push(j);
    }
    return { renderActive: active, renderQueued: queued, projectJobs: filtered };
  }, [jobs, project.id]);

  const exportBlocked = renderActive >= renderLimit;
  const exportProject = () =>
    action.run(async () => {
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
    const timer = window.setInterval(
      () => setPlayhead((s) => Math.min(s + 0.25, project.durationSec)),
      250,
    );
    return () => window.clearInterval(timer);
  }, [playing, mode, project.durationSec]);

  useEffect(() => {
    if (playhead >= project.durationSec || mode !== 'director') setPlaying(false);
  }, [mode, playhead, project.durationSec]);

  const { nodeById, nodeByLabel } = useMemo(() => {
    const byId = new Map<string, VideoCanvasNode>();
    const byLabel = new Map<string, VideoCanvasNode>();
    for (const n of fixture.nodes) {
      byId.set(n.id, n);
      byLabel.set(n.label, n);
    }
    return { nodeById: byId, nodeByLabel: byLabel };
  }, [fixture.nodes]);

  const leaseByKey = useMemo(
    () => new Map(leases.map((l) => [l.lease_key, l])),
    [leases],
  );

  const focusedNode = nodeById.get(focusedNodeId) ?? fixture.nodes[0];
  const shot =
    project.shots.find((s) => playhead < s.start_sec + s.duration_sec) ?? project.shots.at(-1);
  const monitorShot = shot ? nodeById.get(shot.node_id) : undefined;

  const seek = (value: number) => {
    setPlayhead(value);
    const at =
      project.shots.find((s) => value < s.start_sec + s.duration_sec) ?? project.shots.at(-1);
    const node = at ? nodeById.get(at.node_id) : undefined;
    if (node) onFocusNode(node);
  };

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
                {frozen
                  ? '账号已熔断'
                  : exportBlocked
                    ? `排队导出 · ${renderQueued}`
                    : `导出成片 · ${renderActive}/${renderLimit}`}
              </span>
            </button>
          </div>
        </header>

        {(action.error || queue.error) && (
          <p className="vw-notice" role="alert">
            {action.error || queue.error}
          </p>
        )}

        <div className="vw-body">
          {mode === 'canvas' && (
            <VideoCanvasPane
              fixture={fixture}
              project={project}
              focusedNode={focusedNode}
              nodeById={nodeById}
              leaseByKey={leaseByKey}
              activeAssetId={activeAssetId}
              drawerCollapsed={drawerCollapsed}
              zoomPct={zoomPct}
              playhead={playhead}
              activeShotNodeId={shot?.node_id}
              onSelectAsset={setActiveAssetId}
              onToggleDrawer={onToggleDrawer}
              onFocusNode={onFocusNode}
              onChangeMode={onChangeMode}
              onChangeZoom={onChangeZoom}
              onSeek={seek}
            />
          )}

          {mode === 'director' && (
            <VideoDirectorPane
              project={project}
              monitorShot={monitorShot}
              playhead={playhead}
              playing={playing}
              renderActive={renderActive}
              renderLimit={renderLimit}
              renderQueued={renderQueued}
              projectJobs={projectJobs}
              busy={action.busy}
              onTogglePlay={() => {
                if (playhead >= project.durationSec) setPlayhead(0);
                setPlaying(!playing);
              }}
              onCancelJob={(jobId) =>
                action.run(async () => {
                  await cancelQueuedRender(jobId);
                  setRevision((n) => n + 1);
                })
              }
            />
          )}

          {mode === 'library' && (
            <VideoLibraryPane
              fixture={fixture}
              nodeByLabel={nodeByLabel}
              usedOnly={usedOnly}
              onToggleUsedOnly={setUsedOnly}
              onInspectAssetNode={(assetId, node) => {
                setActiveAssetId(assetId);
                onFocusNode(node);
                onChangeMode('canvas');
              }}
            />
          )}

          {mode === 'method' && (
            <VideoMethodPane
              projectId={project.id}
              run={run}
              method={method}
              version={version}
              bindings={bindings}
              playbookError={playbookError}
            />
          )}
        </div>
      </div>
    </section>
  );
}
