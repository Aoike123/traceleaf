import { useEffect, useState } from 'react';
import type {
  ExecutionTrack,
  NavSection,
  RoutingStrategy,
  StudioId,
  ThreadNode,
  ThreadRecord,
  VideoSceneNode,
} from './contracts/os.ts';
import { detectBridgeMode } from './lib/bridge.ts';
import { createInitialPreviewState, INITIAL_CONTEXT_BREAKDOWN } from './lib/preview-data.ts';
import { formatUsd } from './lib/telemetry-math.ts';
import { forkNodesFrom } from './lib/thread-tree.ts';
import { CfoPage } from './pages/cfo/CfoPage.tsx';
import { PoolsPage } from './pages/pools/PoolsPage.tsx';
import { SopPage } from './pages/sop/SopPage.tsx';
import { AttentionBar } from './shell/AttentionBar.tsx';
import { CommandStream } from './shell/CommandStream.tsx';
import { NavRail } from './shell/NavRail.tsx';
import { StatusCapsule } from './shell/StatusCapsule.tsx';
import { ThreadTree } from './shell/ThreadTree.tsx';
import { CodeStudioStage } from './studios/code/CodeStudioStage.tsx';
import { VideoStudioStage } from './studios/video/VideoStudioStage.tsx';

export function App() {
  const bridge = detectBridgeMode();
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [nav, setNav] = useState<NavSection>('video');
  const [state, setState] = useState(() => createInitialPreviewState());
  const [activeThreadId, setActiveThreadId] = useState<string>('thr_vid_main');
  const [focusedVideoNodeId, setFocusedVideoNodeId] = useState<string | null>('comp_main_60s');
  const [focusLabel, setFocusLabel] = useState<string | null>('主合成 · comp_main_60s');

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  const activeThread =
    state.threads.find((t) => t.id === activeThreadId) ?? state.threads[0];
  const childThreads = state.threads.filter(
    (t) => t.parent_thread_id === activeThread?.id,
  );
  const videoWorkspace = state.workspaces.find((w) => w.studio_id === 'video');
  const codeWorkspace = state.workspaces.find((w) => w.studio_id === 'code');

  const latestCallForThread = state.llmCalls.find(
    (c) => c.thread_id === activeThread?.id,
  );
  const contextPercent =
    (INITIAL_CONTEXT_BREAKDOWN.total_tokens / INITIAL_CONTEXT_BREAKDOWN.context_window) * 100;
  const activeDeliverableCost = state.llmCalls
    .filter((c) => c.studio_id === activeThread?.studio_id)
    .reduce((sum, c) => sum + (c.cost_usd ?? 0), 0) +
    state.mediaJobs
      .filter((m) => m.studio_id === activeThread?.studio_id)
      .reduce((sum, m) => sum + (m.cost_usd ?? 0), 0);

  const handleSelectNav = (section: NavSection) => {
    setNav(section);
    if (section === 'video' || section === 'code') {
      const matching = state.threads.find((t) => t.studio_id === section && !t.parent_thread_id);
      if (matching) setActiveThreadId(matching.id);
    }
  };

  const handleSelectThread = (threadId: string) => {
    setActiveThreadId(threadId);
    const thr = state.threads.find((t) => t.id === threadId);
    if (thr && (nav === 'video' || nav === 'code')) {
      setNav(thr.studio_id);
    }
  };

  const handleSwitchLeaf = (threadId: string, leafId: string) => {
    setState((prev) => ({
      ...prev,
      threads: prev.threads.map((t) =>
        t.id === threadId ? { ...t, active_leaf_id: leafId } : t,
      ),
    }));
  };

  const handleCreateThread = (studioId: StudioId, workspaceId: string) => {
    const id = `thr_${Date.now()}`;
    const nodeId = `node_${Date.now()}`;
    const nextThread: ThreadRecord = {
      id,
      workspace_id: workspaceId,
      studio_id: studioId,
      parent_thread_id: null,
      role_id: studioId === 'video' ? 'video_director' : 'rust_architect',
      title: studioId === 'video' ? '新视频并发分支' : '新 Worktree 开发线程',
      active_leaf_id: nodeId,
      track:
        studioId === 'video'
          ? { track: 'native', pool_id: 'pool_api_sticky', model: 'gpt-5.4', reasoning_effort: 'high' }
          : {
              track: 'external_cli',
              backend: 'codex',
              pool_id: 'pool_codex_oauth',
              model: 'gpt-6.2-astra',
              reasoning_effort: 'max',
            },
      ext_session_id: null,
      isolation_ref: studioId === 'code' ? `wt-${id.slice(-4)}` : workspaceId,
      status: 'idle',
      archived: false,
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    };
    const seedNode: ThreadNode = {
      id: nodeId,
      thread_id: id,
      parent_node_id: null,
      turn_seq: 1,
      kind: 'message',
      payload: {
        role: 'assistant',
        text:
          studioId === 'video'
            ? '已创建独立视频工作流线程，请下达指令或点击画布节点锁定焦点。'
            : '已分配独立 Git Worktree 线程，可下达代码重构或审查任务。',
      },
      created_at_ms: Date.now(),
    };
    setState((prev) => ({
      ...prev,
      threads: [nextThread, ...prev.threads],
      nodes: [...prev.nodes, seedNode],
    }));
    setActiveThreadId(id);
    setNav(studioId);
  };

  const handleSendTurn = (text: string, imageNames: string[]) => {
    if (!activeThread) return;
    const now = Date.now();
    const userNodeId = `node_u_${now}`;
    const assistantNodeId = `node_a_${now + 1}`;
    const userNode: ThreadNode = {
      id: userNodeId,
      thread_id: activeThread.id,
      parent_node_id: activeThread.active_leaf_id,
      turn_seq: 3,
      kind: 'message',
      payload: {
        role: 'user',
        text: text || '(仅参考图片)',
        image_names: imageNames,
        focus_label: focusLabel ?? undefined,
      },
      created_at_ms: now,
    };
    const assistantNode: ThreadNode = {
      id: assistantNodeId,
      thread_id: activeThread.id,
      parent_node_id: userNodeId,
      turn_seq: 3,
      kind: 'message',
      payload: {
        role: 'assistant',
        text: bridge.kernelConnected
          ? '已派发至 Rust AgentRuntime 执行。'
          : '【预览回执】指令已进入本分支前缀链；待 MSVC + Tauri 内核连接后将直接驱动 Track A / Track B 实时流式执行。',
        track_label:
          activeThread.track.track === 'native'
            ? `Track A · ${activeThread.track.model}`
            : `Track B · ${activeThread.track.backend}`,
        cost_usd: 0,
        tokens_summary: '预览模拟回执（未计入 CFO 账本）',
      },
      created_at_ms: now + 1,
    };
    setState((prev) => ({
      ...prev,
      nodes: [...prev.nodes, userNode, assistantNode],
      threads: prev.threads.map((t) =>
        t.id === activeThread.id
          ? { ...t, active_leaf_id: assistantNodeId, updated_at_ms: now }
          : t,
      ),
    }));
  };

  const handleForkFromNode = (nodeId: string) => {
    if (!activeThread) return;
    const newId = `thr_fork_${Date.now()}`;
    const { forkedThread, clonedNodes } = forkNodesFrom(
      activeThread,
      state.nodes,
      nodeId,
      newId,
      `${activeThread.title} (分支)`,
      Date.now(),
    );
    setState((prev) => ({
      ...prev,
      threads: [forkedThread, ...prev.threads],
      nodes: [...prev.nodes, ...clonedNodes],
    }));
    setActiveThreadId(newId);
  };

  const handleSwitchTrack = (nextTrack: ExecutionTrack) => {
    if (!activeThread) return;
    const now = Date.now();
    const handoffId = `node_ho_${now}`;
    const handoffNode: ThreadNode = {
      id: handoffId,
      thread_id: activeThread.id,
      parent_node_id: activeThread.active_leaf_id,
      turn_seq: 3,
      kind: 'handoff',
      payload: {
        role: 'system_handoff',
        text: `CanonicalTranscript Handoff：已切换执行轨道至 ${
          nextTrack.track === 'native'
            ? `Track A NativeLoop (${nextTrack.model})`
            : `Track B ${nextTrack.backend} (${nextTrack.model ?? 'default'})`
        }，保留当前焦点与完整前缀记忆。`,
      },
      created_at_ms: now,
    };
    setState((prev) => ({
      ...prev,
      nodes: [...prev.nodes, handoffNode],
      threads: prev.threads.map((t) =>
        t.id === activeThread.id
          ? { ...t, track: nextTrack, active_leaf_id: handoffId, updated_at_ms: now }
          : t,
      ),
    }));
  };

  const handleFocusVideoNode = (node: VideoSceneNode) => {
    setFocusedVideoNodeId(node.id);
    setFocusLabel(node.label);
  };

  const handleTriggerExport = () => {
    setState((prev) => {
      if (prev.renderActive < prev.renderLimit) {
        return { ...prev, renderActive: prev.renderActive + 1 };
      }
      return { ...prev, renderQueued: prev.renderQueued + 1 };
    });
  };

  return (
    <div className="meridian-app">
      {/* Top Bar: Global CEO Attention Queue + Status Capsule */}
      <header className="meridian-topbar">
        <AttentionBar
          items={state.attentions}
          onResolve={(id, decision, note) => {
            setState((prev) => ({
              ...prev,
              attentions: prev.attentions.map((a) =>
                a.id === id
                  ? { ...a, status: 'resolved', resolution: { decision, note } }
                  : a,
              ),
            }));
          }}
          onJumpThread={(threadId, studioId) => {
            setActiveThreadId(threadId);
            setNav(studioId);
          }}
        />
        <StatusCapsule
          track={activeThread?.track}
          contextPercent={contextPercent}
          tokPerSec={latestCallForThread?.stream_tok_per_sec ?? null}
          deliverableCostUsd={activeDeliverableCost}
          kernelConnected={bridge.kernelConnected}
        />
      </header>

      {/* Main 3-Pane Body */}
      <div className="meridian-body">
        <NavRail
          active={nav}
          onSelect={handleSelectNav}
          theme={theme}
          onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
          kernelConnected={bridge.kernelConnected}
        />

        <ThreadTree
          workspaces={state.workspaces}
          threads={state.threads}
          nodes={state.nodes}
          activeThreadId={activeThread?.id ?? ''}
          onSelectThread={handleSelectThread}
          onSwitchLeaf={handleSwitchLeaf}
          onCreateThread={handleCreateThread}
        />

        <main className="main-stage">
          {nav === 'video' && (
            <VideoStudioStage
              workspace={videoWorkspace}
              sceneNodes={state.videoNodes}
              leases={state.leases}
              focusedNodeId={focusedVideoNodeId}
              renderLimit={state.renderLimit}
              renderActive={state.renderActive}
              renderQueued={state.renderQueued}
              onFocusNode={handleFocusVideoNode}
              onTriggerExport={handleTriggerExport}
            />
          )}
          {nav === 'code' && (
            <CodeStudioStage
              workspace={codeWorkspace}
              diffs={state.codeDiffs}
              onRevertFile={(worktreeId, filePath) => {
                setState((prev) => ({
                  ...prev,
                  codeDiffs: prev.codeDiffs.map((d) =>
                    d.worktree_id === worktreeId && d.file_path === filePath
                      ? { ...d, status: 'reverted' }
                      : d,
                  ),
                }));
              }}
              onFocusFile={(filePath) => setFocusLabel(filePath)}
            />
          )}
          {nav === 'pools' && (
            <PoolsPage
              endpoints={state.endpoints}
              roleRoutes={state.roleRoutes}
              poolStrategies={state.poolStrategies}
              quotaCycles={state.quotaCycles}
              autoWakeEnabled={state.autoWakeEnabled}
              onToggleEndpoint={(id) => {
                setState((prev) => ({
                  ...prev,
                  endpoints: prev.endpoints.map((ep) =>
                    ep.id === id ? { ...ep, enabled: !ep.enabled } : ep,
                  ),
                }));
              }}
              onSimulateCooldown={(id) => {
                setState((prev) => ({
                  ...prev,
                  endpoints: prev.endpoints.map((ep) => {
                    if (ep.id !== id) return ep;
                    const active = ep.cooldown_until_ms && ep.cooldown_until_ms > Date.now();
                    return {
                      ...ep,
                      cooldown_until_ms: active ? null : Date.now() + 60_000,
                      cooldown_reason: active ? null : '429 rate limit',
                    };
                  }),
                }));
              }}
              onChangeStrategy={(poolId, strategy: RoutingStrategy) => {
                setState((prev) => ({
                  ...prev,
                  poolStrategies: { ...prev.poolStrategies, [poolId]: strategy },
                }));
              }}
              onToggleAutoWake={() =>
                setState((prev) => ({ ...prev, autoWakeEnabled: !prev.autoWakeEnabled }))
              }
              onAddApiEndpoint={(baseUrl, model) => {
                setState((prev) => ({
                  ...prev,
                  endpoints: [
                    ...prev.endpoints,
                    {
                      id: `ep_custom_${Date.now().toString().slice(-4)}`,
                      pool_id: 'pool_api_sticky',
                      endpoint_kind: {
                        kind: 'llm_api',
                        protocol: 'openai_completions',
                        base_url: baseUrl,
                      },
                      credential_ref: 'keychain:meridian/custom',
                      models: [model],
                      weight: 80,
                      max_concurrency: 4,
                      enabled: true,
                      active_permits: 0,
                      avg_latency_ms: 400,
                    },
                  ],
                }));
              }}
            />
          )}
          {nav === 'cfo' && (
            <CfoPage
              llmCalls={state.llmCalls}
              mediaJobs={state.mediaJobs}
              quotaCycles={state.quotaCycles}
              contextBreakdown={INITIAL_CONTEXT_BREAKDOWN}
            />
          )}
          {nav === 'sop' && (
            <SopPage workflows={state.workflows} sopMethods={state.sopMethods} />
          )}

          {/* Footer status note */}
          <div
            className="mono"
            style={{
              marginTop: 'auto',
              padding: '6px 16px',
              borderTop: '1px solid var(--vw-line-1)',
              fontSize: 10,
              color: 'var(--vw-text-3)',
              display: 'flex',
              justifyContent: 'space-between',
            }}
          >
            <span>Meridian OS v0.1.0 · {bridge.kernelConnected ? 'Tauri IPC' : 'Web Preview'}</span>
            <span>当前部门累计 {formatUsd(activeDeliverableCost)}</span>
          </div>
        </main>

        <CommandStream
          thread={activeThread}
          childThreads={childThreads}
          nodes={state.nodes}
          followups={state.followups}
          focusLabel={focusLabel}
          onClearFocus={() => setFocusLabel(null)}
          onSendTurn={handleSendTurn}
          onEnqueueFollowup={(text) => {
            if (!activeThread) return;
            setState((prev) => ({
              ...prev,
              followups: [
                ...prev.followups,
                { id: `fu_${Date.now()}`, thread_id: activeThread.id, text, created_at_ms: Date.now() },
              ],
            }));
          }}
          onRemoveFollowup={(id) => {
            setState((prev) => ({
              ...prev,
              followups: prev.followups.filter((f) => f.id !== id),
            }));
          }}
          onForkFromNode={handleForkFromNode}
          onSwitchTrack={handleSwitchTrack}
          onCancelThread={() => {
            if (!activeThread) return;
            setState((prev) => ({
              ...prev,
              threads: prev.threads.map((t) =>
                t.id === activeThread.id ? { ...t, status: 'idle' } : t,
              ),
            }));
          }}
        />
      </div>
    </div>
  );
}
