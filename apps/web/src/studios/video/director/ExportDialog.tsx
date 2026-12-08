import { useUiCopy } from '../../../lib/useUiCopy.ts';
/**
 * Embedded export sheet:
 * Pre-flight checks (voice readiness, unresolved annotations, `stale_nodes_blocking`),
 * export parameters, queue status, and cancel (`cancelQueuedRender` vs `vw_export_cancel`).
 */
import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import type { RenderJob, StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  CompositionDocument,
  RenderQueueStats,
  VideoStudioPort,
} from '../../../contracts/video-studio.ts';
import {
  VIDEO_ASPECT_PRESETS,
  VIDEO_EXPORT_FORMATS,
  VIDEO_FPS_PRESETS,
} from '../../../lib/studio-options.ts';
import { formatTimecode } from '../components/OpticalCueStrip.tsx';
import { DarkroomSelect } from '../../../shell/DarkroomSelect.tsx';
import { CloseIcon } from '../../../shell/Icons.tsx';
import {
  isFocusOwnedByPopover,
  shouldRestoreFocusForInstance,
} from '../../../shell/popoverFocus.ts';
import type { StaleNodeNotice } from '../state/useVideoWorkspace.ts';
import { ProductImpactDialog } from './ProductImpactDialog.tsx';

export interface ExportDialogProps {
  open: boolean;
  frozen: boolean;
  projectId: string;
  projectLabel: string;
  compositionPath: string;
  compositionDoc: CompositionDocument | null;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  onFlushCompositionSaves: () => Promise<void>;
  staleNodes: StaleNodeNotice[];
  unresolvedComments: number;
  voicePaths: string[];
  onResolveStaleNodes: (nodeIds: string[], action: 'keep_current' | 'waive') => void;
  onInspectVoice?: (voicePath: string) => void;
  onLocateNode?: (nodeId: string) => void;
  onClose: () => void;
}

export function ExportDialog({
  open,
  frozen,
  projectId,
  projectLabel,
  compositionPath,
  compositionDoc,
  port,
  ctx,
  onFlushCompositionSaves,
  staleNodes,
  unresolvedComments,
  voicePaths,
  onResolveStaleNodes,
  onInspectVoice,
  onLocateNode,
  onClose,
}: ExportDialogProps) {
  const copy = useUiCopy();
  const [aspectId, setAspectId] = useState('1080p');
  const [fps, setFps] = useState('30');
  const [format, setFormat] = useState<'mp4' | 'mov' | 'webm'>('mp4');
  const [outputRelPath, setOutputRelPath] = useState(`exports/${projectId}.mp4`);

  const [jobs, setJobs] = useState<RenderJob[]>([]);
  const [stats, setStats] = useState<RenderQueueStats>({
    limit: 2,
    active: 0,
    queued: 0,
    completed: 0,
  });
  const [voiceIssues, setVoiceIssues] = useState<Array<{ path: string; unreadyCount: number }>>([]);
  const [waivers, setWaivers] = useState<Record<string, string>>({});
  const [impactOpen, setImpactOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const titleId = useId();
  const sheetRef = useRef<HTMLElement | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const openInstanceTokenRef = useRef(0);
  const prevOpenRef = useRef(false);
  const focusRestoreRafRef = useRef<number | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const nav = useOptionalShellNavigation();
  const hasShellNav = Boolean(nav);

  if (open && !prevOpenRef.current) {
    openInstanceTokenRef.current += 1;
    if (focusRestoreRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(focusRestoreRafRef.current);
      focusRestoreRafRef.current = null;
    }
  }
  prevOpenRef.current = open;

  const closeAndRestoreFocus = useCallback(() => {
    const opener = openerRef.current;
    openerRef.current = null;
    const sheetEl = sheetRef.current;
    const closingToken = openInstanceTokenRef.current;
    const active = typeof document !== 'undefined' ? document.activeElement : null;
    const ownedAtClose = isFocusOwnedByPopover({
      trigger: opener,
      popover: sheetEl,
      activeElement: active,
    });
    onCloseRef.current();
    if (!ownedAtClose || typeof requestAnimationFrame !== 'function') return;
    const rafId = requestAnimationFrame(() => {
      if (focusRestoreRafRef.current === rafId) {
        focusRestoreRafRef.current = null;
      }
      const currentActive = typeof document !== 'undefined' ? document.activeElement : null;
      const canRestore = shouldRestoreFocusForInstance({
        currentToken: openInstanceTokenRef.current,
        closingToken,
        opener,
        container: sheetEl,
        activeElement: currentActive,
      });
      if (!canRestore) return;
      if (opener && opener.isConnected) {
        opener.focus({ preventScroll: true });
      } else {
        const anchor = document.querySelector<HTMLElement>(
          '.vw-director, .vw-figstage, .center-stage',
        );
        anchor?.focus({ preventScroll: true });
      }
    });
    focusRestoreRafRef.current = rafId;
  }, []);

  useEscapeLayer(
    2,
    open && impactOpen,
    () => {
      setImpactOpen(false);
      return true;
    },
    'export-impact',
  );

  useEscapeLayer(
    2,
    open && !impactOpen,
    () => {
      closeAndRestoreFocus();
      return true;
    },
    'export-dialog',
  );

  useEffect(() => {
    if (!open) return;
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (active && !sheetRef.current?.contains(active)) {
      openerRef.current = active;
    }
    const focusFirst = () => {
      const closeBtn = sheetRef.current?.querySelector<HTMLElement>(
        'button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex="-1"])',
      );
      (closeBtn ?? sheetRef.current)?.focus({ preventScroll: true });
    };
    focusFirst();
    const raf = requestAnimationFrame(focusFirst);
    return () => {
      cancelAnimationFrame(raf);
    };
  }, [open]);

  useEffect(() => {
    if (!open || hasShellNav) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      event.preventDefault();
      if (impactOpen) setImpactOpen(false);
      else closeAndRestoreFocus();
    };
    window.addEventListener('keydown', escape);
    return () => {
      window.removeEventListener('keydown', escape);
    };
  }, [open, impactOpen, hasShellNav, closeAndRestoreFocus]);

  useEffect(() => {
    setOutputRelPath(`exports/${projectId}.${format}`);
  }, [projectId, format]);

  const refreshQueue = useCallback(async () => {
    try {
      const res = await port.getExportStatus(ctx);
      setJobs(res.jobs);
      setStats(res.stats);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [port, ctx]);

  useEffect(() => {
    if (!open) return;
    setError('');
    void refreshQueue();
    const timer = window.setInterval(() => {
      void refreshQueue();
    }, 1200);

    let alive = true;
    void Promise.all(
      voicePaths.map(async (vp) => {
        try {
          const { doc } = await port.readVoice(ctx, vp);
          const unready = doc.sentences.filter(
            (s) => s.text.trim().length > 0 && s.state !== 'ready',
          ).length;
          return { path: vp, unreadyCount: unready };
        } catch {
          return { path: vp, unreadyCount: 0 };
        }
      }),
    ).then((list) => {
      if (alive) setVoiceIssues(list.filter((x) => x.unreadyCount > 0));
    });

    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [open, refreshQueue, voicePaths, port, ctx]);

  const preset = useMemo(
    () => VIDEO_ASPECT_PRESETS.find((p) => p.id === aspectId) ?? VIDEO_ASPECT_PRESETS[0],
    [aspectId],
  );

  const isWaived = (node: StaleNodeNotice) => waivers[node.nodeId] === node.reason;
  const pendingStale = staleNodes.filter((node) => !isWaived(node));
  const waivedNodes = staleNodes.filter(isWaived).map((node) => node.nodeId);
  const staleBlocking = pendingStale.length > 0;

  const startExport = async () => {
    if (frozen) return;
    if (staleBlocking) {
      setImpactOpen(true);
      return;
    }
    setBusy(true);
    setError('');
    try {
      await onFlushCompositionSaves();
      const safeOut = outputRelPath.trim() || `exports/${projectId}.${format}`;
      await port.enqueueExport(ctx, {
        compositionPath: compositionPath || 'main.composition.json',
        deliverableId: projectId,
        outputRelPath: safeOut,
        width: preset.width,
        height: preset.height,
        fps: Number(fps) || 30,
        format,
        waivedStaleNodeIds: waivedNodes.length ? waivedNodes : undefined,
      });
      await refreshQueue();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCancelJob = async (job: RenderJob) => {
    setBusy(true);
    setError('');
    try {
      const nextJobs = await port.cancelExport(ctx, job.id, job.state);
      setJobs(nextJobs);
      await refreshQueue();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  if (!open) return null;

  return (
    <aside
      ref={sheetRef}
      className="vw-right-sheet"
      role="dialog"
      aria-labelledby={titleId}
      tabIndex={-1}
      style={{ padding: 0, gap: 0, borderLeft: '1px solid var(--vw-line)' }}
    >
      <header className="vw-portal-dialog-head">
        <div className="ellipsis">
          <strong id={titleId}>{copy('export.ExportVideo')}</strong>
          <small style={{ display: 'block', color: 'var(--vw-text-3)' }}>{projectLabel}</small>
        </div>
        <button type="button" className="vw-iconbtn" aria-label={copy('export.CloseExportPanel')} onClick={closeAndRestoreFocus}>
          <CloseIcon />
        </button>
      </header>
      <div className="vw-portal-dialog-body" style={{ padding: 12, scrollbarGutter: 'stable' }}>
        {error && (
          <div
            role="alert"
            style={{
              padding: '10px 12px',
              borderRadius: 'var(--vw-r)',
              border: '1px solid rgba(242, 125, 117, 0.42)',
              background: 'var(--vw-err-weak)',
              color: 'var(--vw-err)',
              fontSize: 12.5,
            }}
          >
            {error}
          </div>
        )}

        {/* Pre-Flight Checks */}
        <section
          style={{
            display: 'flex',
            flexDirection: 'column',
            gap: 8,
            padding: 12,
            borderRadius: 'var(--vw-r-lg)',
            background: 'var(--vw-card)',
          }}
        >
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
            <strong style={{ fontSize: 12.5 }}>{copy('export.PreflightChecklist')}</strong>
            <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              {copy('export.Duration')} {formatTimecode(compositionDoc?.duration ?? 0, Number(fps) || 30)}
            </span>
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 12 }}>
            <span>{copy('export.VoiceoverReadiness')}</span>
            {voiceIssues.length > 0 ? (
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <span className="vw-badge is-warn">
                  {voiceIssues.reduce((s, x) => s + x.unreadyCount, 0)} {copy('export.sentencesToSynthesize')}
                </span>
                {onInspectVoice && (
                  <button
                    type="button"
                    className="vw-btn vw-btn-ghost"
                    style={{ minHeight: 24 }}
                    onClick={() => {
                      onInspectVoice(voiceIssues[0].path);
                      onClose();
                    }}
                  >
                    {copy('export.Synthesize')}
                  </button>
                )}
              </div>
            ) : (
              <span className="vw-badge is-ok">{copy('export.Ready')}</span>
            )}
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 12 }}>
            <span>{copy('export.OpenReviewComments')}</span>
            {unresolvedComments > 0 ? (
              <span className="vw-badge is-warn">{unresolvedComments} {copy('export.awaitingReview')}</span>
            ) : (
              <span className="vw-badge is-ok">{copy('export.AllResolved')}</span>
            )}
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 12 }}>
            <span>{copy('export.SourceMediaStatus')}</span>
            {staleBlocking ? (
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <span className="vw-badge is-warn">{pendingStale.length} {copy('export.toReview')}</span>
                <button
                  type="button"
                  className="vw-btn vw-btn-primary"
                  style={{ minHeight: 24, padding: '0 8px', fontSize: 11 }}
                  onClick={() => setImpactOpen(true)}
                >
                  {copy('export.ReviewNow')}
                </button>
              </div>
            ) : (
              <span className="vw-badge is-ok">
                {waivedNodes.length ? copy('export.Waived') : copy('export.UpToDate')}
              </span>
            )}
          </div>
        </section>

        {impactOpen && (
          <ProductImpactDialog
            open
            staleNodes={pendingStale}
            onLocateNode={(id) => {
              onLocateNode?.(id);
              onClose();
            }}
            onConfirmDecision={(decision, nodeIds) => {
              if (decision === 'keep_current') onResolveStaleNodes(nodeIds, decision);
              else setWaivers((current) => ({
                ...current,
                ...Object.fromEntries(
                  pendingStale.filter((node) => nodeIds.includes(node.nodeId)).map((node) => [node.nodeId, node.reason]),
                ),
              }));
              if (nodeIds.length === pendingStale.length) setImpactOpen(false);
            }}
            onClose={() => setImpactOpen(false)}
          />
        )}

        <section style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 128px), 1fr))', gap: 10 }}>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 5, fontSize: 12 }}>
            <span style={{ color: 'var(--vw-text-2)' }}>{copy('export.FrameSizeAndResolution')}</span>
            <DarkroomSelect
              ariaLabel={copy('export.SelectExportResolution')}
              value={aspectId}
              options={VIDEO_ASPECT_PRESETS.map((p) => ({ value: p.id, label: nav?.lang === 'en' ? p.aspect + ' (' + p.width + '×' + p.height + ')' : p.label }))}
              onChange={setAspectId}
            />
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 5, fontSize: 12 }}>
            <span style={{ color: 'var(--vw-text-2)' }}>{copy('export.FrameRate')}</span>
            <DarkroomSelect
              ariaLabel={copy('export.SelectFrameRate')}
              value={fps}
              options={VIDEO_FPS_PRESETS.map((n) => ({ value: String(n), label: `${n} fps` }))}
              onChange={setFps}
            />
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 5, fontSize: 12 }}>
            <span style={{ color: 'var(--vw-text-2)' }}>{copy('export.ContainerFormat')}</span>
            <DarkroomSelect
              ariaLabel={copy('export.SelectFormat')}
              value={format}
              options={VIDEO_EXPORT_FORMATS.map((f) => ({ value: f.id, label: f.label }))}
              onChange={(val) => setFormat(val as 'mp4' | 'mov' | 'webm')}
            />
          </div>

          <label style={{ display: 'flex', flexDirection: 'column', gap: 5, fontSize: 12, gridColumn: '1 / -1' }}>
            <span style={{ color: 'var(--vw-text-2)' }}>{copy('export.RelativeOutputPath')}</span>
            <input
              type="text"
              className="vw-input vw-mono"
              style={{ fontSize: 12 }}
              value={outputRelPath}
              onChange={(e) => setOutputRelPath(e.target.value)}
            />
          </label>
        </section>

        {/* Render Queue */}
        <section style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
            <strong style={{ fontSize: 12.5 }}>{copy('export.RenderQueue')}</strong>
            <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
              {copy('export.Running')} {stats.active}/{stats.limit} {copy('export.Queued')} {stats.queued}
            </span>
          </div>

          {jobs.length === 0 ? (
            <div style={{ fontSize: 12, color: 'var(--vw-text-3)', padding: '8px 0' }}>
              {copy('export.NoExportJobsStartAnExportToAddItToTheQueue')}
            </div>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              {jobs.map((job) => {
                const cancellable = job.state === 'queued' || job.state === 'running';
                return (
                  <div
                    key={job.id}
                    style={{
                      padding: '8px 10px',
                      borderRadius: 'var(--vw-r)',
                      border: '1px solid var(--vw-line)',
                      background: 'var(--vw-card)',
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 10,
                    }}
                  >
                    <div style={{ display: 'flex', flexDirection: 'column', gap: 2, minWidth: 0 }}>
                      <span className="vw-mono" style={{ fontSize: 12, color: 'var(--vw-text)' }}>
                        {job.output_rel_path || job.project_id}
                      </span>
                      <span style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                        {job.stage || job.state}
                        {job.progress !== undefined ? ` · ${Math.round(job.progress * 100)}%` : ''}
                      </span>
                    </div>
                    <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                      <span
                        className={`vw-badge ${
                          job.state === 'completed'
                            ? 'is-ok'
                            : job.state === 'failed'
                              ? 'is-err'
                              : job.state === 'running'
                                ? 'is-warn'
                                : ''
                        }`}
                      >
                        {job.state === 'completed'
                          ? copy('export.Completed')
                          : job.state === 'running'
                            ? copy('export.Rendering')
                            : job.state === 'queued'
                              ? copy('export.QueuedFiltered')
                              : job.state === 'cancelled'
                                ? copy('export.Cancelled')
                                : copy('export.Failed')}
                      </span>
                      {cancellable && (
                        <button
                          type="button"
                          className="vw-btn vw-btn-danger"
                          style={{ minHeight: 24, padding: '0 8px', fontSize: 11 }}
                          disabled={busy}
                          onClick={() => void handleCancelJob(job)}
                        >
                          {copy('export.Cancel')}
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>
      </div>
      <footer className="vw-portal-dialog-foot">
        <button
          type="button"
          className="vw-btn vw-btn-final"
          disabled={busy || frozen}
          onClick={() => void startExport()}
        >
          {frozen
            ? copy('export.AccountPaused')
            : staleBlocking
              ? copy('export.ReviewUpstreamChanges')
              : busy
                ? copy('export.Submitting')
                : copy('export.StartExport')}
        </button>
      </footer>
    </aside>
  );
}
