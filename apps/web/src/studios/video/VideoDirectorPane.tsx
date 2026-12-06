/**
 * Director monitor pane with constant #0A0B0E D65 optical surround and Remotion render queue.
 */
import type { RenderJob } from '../../contracts/os.ts';
import { formatTimecode } from '../../lib/telemetry-math.ts';
import type { VideoCanvasNode, VideoProjectEntry } from '../../lib/workspace-fixtures.ts';

export interface VideoDirectorPaneProps {
  project: VideoProjectEntry;
  monitorShot?: VideoCanvasNode;
  playhead: number;
  playing: boolean;
  renderActive: number;
  renderLimit: number;
  renderQueued: number;
  projectJobs: RenderJob[];
  busy: boolean;
  onTogglePlay: () => void;
  onCancelJob: (jobId: string) => void;
}

const JOB_STATE_LABEL: Record<RenderJob['state'], string> = {
  running: '渲染中',
  queued: '排队中',
  completed: '已完成',
  cancelled: '已撤销',
  failed: '失败',
};

export function VideoDirectorPane({
  project,
  monitorShot,
  playhead,
  playing,
  renderActive,
  renderLimit,
  renderQueued,
  projectJobs,
  busy,
  onTogglePlay,
  onCancelJob,
}: VideoDirectorPaneProps) {
  return (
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
          <button className="btn-xs" aria-pressed={playing} onClick={onTogglePlay}>
            {playing ? '暂停监看' : '播放监看'}
          </button>
        </div>
      </div>

      <div className="ops-line">
        <h3 className="section-title">渲染队列</h3>
        <span className="num">
          运行 {renderActive}/{renderLimit} · 排队 {renderQueued}
        </span>
      </div>
      <ul className="plain-list">
        {projectJobs.map((j) => (
          <li key={j.id}>
            <span>
              成片导出 · <span className="mono">{j.id.slice(0, 8)}</span>
            </span>
            <span>{JOB_STATE_LABEL[j.state]}</span>
            {j.cancellable && (
              <button
                className="btn-xs"
                disabled={busy}
                onClick={() => onCancelJob(j.id)}
              >
                撤销排队
              </button>
            )}
          </li>
        ))}
      </ul>
      {projectJobs.length === 0 && <small>本项目暂无导出任务</small>}
    </div>
  );
}
