import { useUiCopy } from '../../../lib/useUiCopy.ts';
import type { VideoTurnObserver } from '../../../contracts/video-studio.ts';
/**
 * Video Studio Right Slot (`rightSlot` registered in WorkspaceViewRegistry):
 * - Tab 1 (`属性与生成`): VideoNodeInspectorPane, AI Image/Video generation trigger
 *   (`port.generateImage` / `port.generateVideo` + `recentMediaJobs`), on-demand AssetHub
 *   picker ("用到项目" `applyAssetToProject` + "放到画布"), and method/export triggers.
 * - Tab 2 (`导演助手`): Collapsible AssistantPane powered by unified `Composer` without
 *   any fixed height clamp.
 */
import { useEffect, useState } from 'react';
import {
  buildPreThreadQueueKey,
  type AssistantFocusMode,
} from '../../../app/hooks/threadStreamingReducer.ts';
import { useScopedAssistantMessages } from '../../../app/contexts/ThreadMessagesContext.tsx';
import { useWorkbench } from '../../../app/WorkbenchContext.tsx';
import type { StudioSessionCtx } from '../../../contracts/os.ts';
import type {
  VideoFocusSelection,
  VideoNodeKind,
  VideoStudioPort,
} from '../../../contracts/video-studio.ts';
import { bindProjectMethod } from '../../../lib/bridge.ts';
import {
  applyAssetToProject,
  listGlobalAssets,
  type GlobalAssetRecord,
} from '../../../lib/bridge/platform.ts';
import { ASSISTANT_SUGGESTION_TEMPLATES } from '../../../lib/studio-options.ts';
import { ChevronIcon } from '../../../shell/Icons.tsx';
import { AssistantPane } from '../../../shell/right-rail/DirectorAssistantPane.tsx';
import { InspectorPane } from '../../../shell/right-rail/VideoNodeInspectorPane.tsx';
import {
  AmbiguousMediaAlertCards,
  collectAmbiguousMediaAlerts,
} from '../components/AmbiguousMediaAlerts.tsx';

export interface VideoRightInspectorProps {
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  selection: VideoFocusSelection | null;
  projectLabel: string;
  workspaceId: string;
  staleCount: number;
  frozen: boolean;
  onPlaceOnCanvas: (payload: { asset: string; label: string; kind: VideoNodeKind }) => void;
  onRefreshWorkspace: () => void;
  onOpenExport?: () => void;
  onSendDirectorTurn: (
    text: string,
    focus?: VideoFocusSelection | null,
    focusMode?: AssistantFocusMode,
    observer?: VideoTurnObserver,
  ) => Promise<boolean>;
  onForkDirectorThread?: (fromNodeId: string, title?: string) => Promise<void>;
}

export function VideoRightInspector({
  port,
  ctx,
  selection,
  projectLabel,
  workspaceId,
  staleCount,
  frozen,
  onPlaceOnCanvas,
  onRefreshWorkspace,
  onOpenExport,
  onSendDirectorTurn,
  onForkDirectorThread,
}: VideoRightInspectorProps) {
  const copy = useUiCopy();
  const wb = useWorkbench();
  const assistantMessages = useScopedAssistantMessages(wb.derived.activeVideoThread?.id);
  const [tab, setTab] = useState<'inspector' | 'assistant'>('inspector');
  const [drawerMode, setDrawerMode] = useState<'none' | 'method' | 'assets'>('none');

  // AI image / video generation state
  const [mediaKind, setMediaKind] = useState<'image' | 'video'>('image');
  const [prompt, setPrompt] = useState('');
  const [generating, setGenerating] = useState(false);
  const [genMessage, setGenMessage] = useState<{ text: string; isAmbiguous?: boolean; isError?: boolean } | null>(null);

  // On-demand Global AssetHub picker state
  const [assets, setAssets] = useState<GlobalAssetRecord[]>([]);
  const [assetQuery, setAssetQuery] = useState('');
  const [assetBusyId, setAssetBusyId] = useState<string | null>(null);

  useEffect(() => {
    const jobId = wb.deepLinkTarget?.mediaJobId;
    if (!jobId) return;
    setTab('inspector');
    const matchedJob = wb.recentMediaJobs.find((j) => j.job_id === jobId);
    setGenMessage({
      text: matchedJob
        ? copy('inspector.LocatedJob', jobId, matchedJob.status, matchedJob.pool_id)
        : copy('inspector.Located', jobId),
      isAmbiguous: matchedJob?.status === 'ambiguous',
    });
    wb.setDeepLinkTarget(null);
  }, [wb]);

  useEffect(() => {
    if (drawerMode !== 'assets') return;
    let alive = true;
    void listGlobalAssets({ include_trashed: false })
      .then((list) => {
        if (alive) setAssets(list);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [drawerMode]);

  const runMediaGenerate = async () => {
    const trimmed = prompt.trim();
    if (!trimmed || generating) return;
    setGenerating(true);
    setGenMessage(null);
    const stamp = Date.now().toString(36);
    try {
      if (mediaKind === 'image' && port.generateImage) {
        const rel = `assets/gen_img_${stamp}.png`;
        const res = await port.generateImage(ctx, {
          outputRelPath: rel,
          prompt: trimmed,
        });
        if (res.status === 'ambiguous') {
          setGenMessage({
            text: res.message || copy('inspector.AmbiguousImage'),
            isAmbiguous: true,
          });
          wb.refreshOperations();
          void port.listRecentMediaJobs?.(workspaceId).then(wb.setRecentMediaJobs).catch(() => {});
        } else {
          setGenMessage({ text: res.message || copy('inspector.GeneratedImage', res.outputRelPath) });
          onPlaceOnCanvas({
            asset: res.outputRelPath,
            label: trimmed.slice(0, 18),
            kind: 'image',
          });
          onRefreshWorkspace();
        }
      } else if (mediaKind === 'video' && port.generateVideo) {
        const rel = `assets/gen_vid_${stamp}.mp4`;
        const res = await port.generateVideo(ctx, {
          outputRelPath: rel,
          prompt: trimmed,
        });
        if (res.status === 'ambiguous') {
          setGenMessage({
            text: res.message || copy('inspector.AmbiguousVideo'),
            isAmbiguous: true,
          });
          wb.refreshOperations();
          void port.listRecentMediaJobs?.(workspaceId).then(wb.setRecentMediaJobs).catch(() => {});
        } else {
          setGenMessage({ text: res.message || copy('inspector.GeneratedVideo', res.outputRelPath) });
          onPlaceOnCanvas({
            asset: res.outputRelPath,
            label: trimmed.slice(0, 18),
            kind: 'video',
          });
          onRefreshWorkspace();
        }
      } else {
        setGenMessage({ text: copy('inspector.Unavailable'), isError: true });
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      const isAmbiguous = msg.includes('ambiguous') || msg.includes('超时');
      if (isAmbiguous) {
        wb.refreshOperations();
        void port.listRecentMediaJobs?.(workspaceId).then(wb.setRecentMediaJobs).catch(() => {});
      }
      setGenMessage({
        text: isAmbiguous ? copy('inspector.Ambiguous', msg) : msg,
        isError: true,
        isAmbiguous,
      });
    } finally {
      setGenerating(false);
    }
  };

  const handleApplyAsset = async (asset: GlobalAssetRecord) => {
    if (!workspaceId || assetBusyId) return;
    setAssetBusyId(asset.id);
    try {
      const applied = await applyAssetToProject(asset.id, workspaceId);
      const kind: VideoNodeKind =
        asset.category === 'voice'
          ? 'voice'
          : asset.category === 'template'
            ? 'composition'
            : 'image';
      onPlaceOnCanvas({
        asset: applied.target_rel_path,
        label: asset.title,
        kind,
      });
      onRefreshWorkspace();
      setDrawerMode('none');
    } finally {
      setAssetBusyId(null);
    }
  };

  const inspectorAmbiguousAlerts = collectAmbiguousMediaAlerts({
    pendingItems: wb.pendingItems,
    resolvedApprovals: wb.resolvedApprovals,
    recentMediaJobs: wb.recentMediaJobs,
    workspaceId,
  });
  const hasAmbiguousGenAlert = inspectorAmbiguousAlerts.some(
    (a) => !a.pack || a.pack === 'generation',
  );

  const filteredAssets = assets.filter((a) => {
    const q = assetQuery.trim().toLowerCase();
    if (!q) return true;
    return `${a.title} ${a.summary} ${a.tags.join(' ')}`.toLowerCase().includes(q);
  });

  return (
    <div className="right-slot-panel">
      <header className="bar">
        <nav className="tabs" role="tablist" aria-label={copy('inspector.Panel')}>
          <button
            type="button"
            role="tab"
            className="tab"
            aria-selected={tab === 'inspector'}
            onClick={() => setTab('inspector')}
          >
            {copy('inspector.Properties')}</button>
          <button
            type="button"
            role="tab"
            className="tab"
            aria-selected={tab === 'assistant'}
            onClick={() => setTab('assistant')}
          >
            {copy('inspector.Assistant')}</button>
        </nav>
        <div className="bar-actions">
          <button
            type="button"
            className="btn-inst is-compact"
            disabled={frozen || !onOpenExport}
            onClick={onOpenExport}
            title={staleCount > 0 ? copy('inspector.StaleAssets', staleCount) : copy('inspector.ExportOptions')}
          >
            <span>{copy('inspector.Export')}</span>
            {staleCount > 0 && <span className="sdot is-warn" aria-hidden="true" />}
          </button>
        </div>
      </header>

      {tab === 'inspector' && (
        <div className="pane">
          <div className="video-right-quick-bar">
            <button
              type="button"
              className="btn-inst is-compact"
              aria-pressed={drawerMode === 'method'}
              onClick={() => setDrawerMode((m) => (m === 'method' ? 'none' : 'method'))}
            >
              <span>{copy('inspector.Method')}{wb.derived.currentMethod?.title ?? copy('inspector.Default')}</span>
              <ChevronIcon size={10} />
            </button>
            <button
              type="button"
              className="btn-inst is-compact"
              aria-pressed={drawerMode === 'assets'}
              onClick={() => setDrawerMode((m) => (m === 'assets' ? 'none' : 'assets'))}
            >
              <span>{copy('inspector.AssetPicker')}</span>
              <ChevronIcon size={10} />
            </button>
          </div>

          {drawerMode === 'method' && (
            <div className="video-right-subdrawer">
              <div className="video-right-subhead">
                <strong>{copy('inspector.BindMethod')}</strong>
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  onClick={() => wb.setActiveOverlay('combo_hub')}
                >
                  {copy('inspector.ManageMethods')}</button>
              </div>
              <div className="seg-pills">
                {wb.methodsData
                  .filter((m) => m.scope === 'video')
                  .map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={wb.derived.currentMethod?.id === m.id}
                      onClick={() => {
                        if (workspaceId) {
                          const bindAction = wb.actions.handleBindProjectMethod
                            ? wb.actions.handleBindProjectMethod(workspaceId, m.id)
                            : bindProjectMethod(workspaceId, m.id).then((saved) => {
                                wb.setProjectMethodBindings((prev) => ({
                                  ...prev,
                                  [saved.workspace_id]: saved.method_id ?? null,
                                }));
                                wb.refreshOperations();
                              });
                          void bindAction.then(() => {
                            setDrawerMode('none');
                          });
                        }
                      }}
                    >
                      {m.title}
                    </button>
                  ))}
              </div>
            </div>
          )}

          {drawerMode === 'assets' && (
            <div className="video-right-subdrawer">
              <div className="video-right-subhead">
                <strong>{copy('inspector.GlobalAssets')}</strong>
                <input
                  className="text-input"
                  style={{ width: 140, minHeight: 24, fontSize: 11.5 }}
                  placeholder={copy('inspector.Filter')}
                  value={assetQuery}
                  onChange={(e) => setAssetQuery(e.target.value)}
                />
              </div>
              <div className="video-asset-picker-list">
                {filteredAssets.length === 0 && (
                  <p className="dim" style={{ fontSize: 12, paddingBlock: 6 }}>
                    {assetQuery.trim() ? copy('inspector.NoMatches') : copy('inspector.Empty')}
                  </p>
                )}
                {filteredAssets.slice(0, 8).map((a) => (
                  <div key={a.id} className="video-asset-pick-row">
                    <div className="ellipsis" style={{ flex: 1 }}>
                      <div style={{ fontSize: 12, fontWeight: 500 }}>{a.title}</div>
                      <div className="dim ellipsis" style={{ fontSize: 11 }}>{a.summary}</div>
                    </div>
                    <button
                      type="button"
                      className="btn-inst is-compact"
                      disabled={assetBusyId === a.id}
                      onClick={() => void handleApplyAsset(a)}
                    >
                      {assetBusyId === a.id ? copy('inspector.Importing') : copy('inspector.UseAsset')}
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          <InspectorPane
            selection={selection}
            projectLabel={projectLabel}
            params={wb.inspectorParams}
            onChangeParam={wb.setInspectorParam}
            onPatchSelection={wb.patchVideoInspector}
          />

          <AmbiguousMediaAlertCards
            alerts={inspectorAmbiguousAlerts}
            onResolveAttention={wb.actions.handleResolveApproval}
          />

          <section className="video-gen-card">
            <div className="video-right-subhead">
              <strong>{copy('inspector.GenerateMedia')}</strong>
              <div className="seg-pills">
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  aria-pressed={mediaKind === 'image'}
                  onClick={() => setMediaKind('image')}
                >
                  {copy('inspector.GenerateImage')}</button>
                <button
                  type="button"
                  className="btn-ghost is-compact"
                  aria-pressed={mediaKind === 'video'}
                  onClick={() => setMediaKind('video')}
                >
                  {copy('inspector.GenerateVideo')}</button>
              </div>
            </div>
            <textarea
              className="text-input"
              rows={2}
              style={{ width: '100%', marginTop: 8, fontSize: 12 }}
              placeholder={
                mediaKind === 'image'
                  ? copy('inspector.ImagePrompt')
                  : copy('inspector.VideoPrompt')
              }
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
            />
            {genMessage && (
              <div
                role="alert"
                className={
                  genMessage.isAmbiguous
                    ? 'inline-attention-card is-ambiguous'
                    : genMessage.isError
                      ? 'error-banner'
                      : 'all-clear-line'
                }
                style={{ marginTop: 8, fontSize: 11.5 }}
              >
                <span>{genMessage.text}</span>
              </div>
            )}
            <div className="action-row" style={{ justifyContent: 'flex-end', marginTop: 8 }}>
              <button
                type="button"
                className="btn-ink is-compact"
                disabled={!prompt.trim() || generating || hasAmbiguousGenAlert}
                title={hasAmbiguousGenAlert ? copy('inspector.GenerationHeld') : undefined}
                onClick={() => void runMediaGenerate()}
              >
                {generating ? copy('inspector.Generating') : mediaKind === 'image' ? copy('inspector.PlaceImage') : copy('inspector.PlaceVideo')}
              </button>
            </div>
          </section>
        </div>
      )}

      {tab === 'assistant' && (() => {
        const videoQueueScopeKey =
          wb.derived.activeVideoThread?.id ??
          buildPreThreadQueueKey(workspaceId, wb.activeEmployee?.id, null);
        return (
        <div className="pane is-flex">
          <AssistantPane
            selection={selection}
            projectLabel={projectLabel}
            workspaceId={workspaceId}
            activeThread={wb.derived.activeVideoThread}
            workflow={wb.videoWorkflow}
            suggestions={ASSISTANT_SUGGESTION_TEMPLATES}
            messages={assistantMessages}
            queue={wb.getTurnQueue(videoQueueScopeKey)}
            onSend={onSendDirectorTurn}
            onSteerTurn={
              wb.derived.activeVideoThread
                ? (text, pinnedThreadId) =>
                    wb.steerTurn(pinnedThreadId ?? wb.derived.activeVideoThread!.id, text)
                : undefined
            }
            onCancelTurn={
              wb.derived.activeVideoThread
                ? () => wb.cancelTurn(wb.derived.activeVideoThread!.id)
                : undefined
            }
            onForkThread={onForkDirectorThread}
            onApprovePhaseGate={wb.approveVideoPhaseGate}
            onClearFocus={() => wb.setVideoFocusSelection(null)}
            onSuggestion={(text) =>
              wb.enqueueTurn(videoQueueScopeKey, text, {
                threadId: wb.derived.activeVideoThread?.id ?? null,
                workspaceId,
                employeeId: wb.activeEmployee?.id ?? null,
                studioId: 'video',
                roleId: wb.activeEmployee?.role_id ?? null,
              })
            }
            onRemoveQueue={(id) => wb.removeTurnQueueItem(videoQueueScopeKey, id)}
            onRetryQueueHead={() => void wb.retryTurnQueueHead(videoQueueScopeKey, 'video')}
            onDispatchQueueHead={() => void wb.dispatchTurnQueueHead(videoQueueScopeKey, 'video')}
            onClearMessages={() => wb.clearAssistantMessages()}
            onOpenEngines={() => wb.setActiveOverlay('engines')}
          />
        </div>
        );
      })()}
    </div>
  );
}
