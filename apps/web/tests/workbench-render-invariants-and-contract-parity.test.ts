import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { createThreadMessagesStore } from '../src/app/contexts/threadMessagesStore.ts';
import { mergeMethodComboBindings } from '../src/app/hooks/useApprovalAndPoolActions.ts';
import {
  approveVideoPhaseGateAction,
  buildCodeSessionCtx,
  buildPreThreadQueueKey,
  dispatchStudioTurnAction,
  enqueueThreadQueueItem,
  findMatchingPhaseGateAttention,
  migrateThreadQueueScope,
  resolveAtomicJumpBinding,
  resolveCodeWorkspaceId,
  validateCanonicalDispatchTarget,
  type TurnQueueMap,
} from '../src/app/hooks/threadStreamingReducer.ts';
import {
  rankMethodComboBindings,
  resolveConfigCascade,
} from '../src/app/hooks/trackResolution.ts';
import { LEFT_PLUGIN_STACK } from '../src/app/spaces.ts';
import {
  registerStudioDescriptor,
  getStudioDescriptor,
} from '../src/app/studioDescriptorRegistry.ts';
import type {
  AttentionItem,
  CodeProjectGroup,
  ComboHubRecord,
  EmployeeRecord,
  MethodComboBinding,
  PoolEndpoint,
  ThreadRecord,
  VideoProjectEntry,
  WorkflowRecord,
} from '../src/contracts/os.ts';
import type { CompositionDocument, VideoCanvasDocument } from '../src/contracts/video-studio.ts';
import {
  KernelCommandError,
  resetPreviewSimulation,
  switchTrack,
} from '../src/lib/bridge/core.ts';
import { switchThreadComboHub } from '../src/lib/bridge/org.ts';
import { upsertUnifiedMethod } from '../src/lib/bridge/platform.ts';
import { listUnifiedMethods } from '../src/lib/bridge/playbooks.ts';
import { EMPTY_BOOTSTRAP_STATE } from '../src/lib/bridge/types.ts';
import { TRANSLATIONS } from '../src/lib/i18n.ts';
import { buildComposerDraftKey, resolveRetryDispatch } from '../src/shell/composerMeta.ts';
import {
  deduplicateWorkspaceActivity,
  resolveNextAttentionFocusId,
} from '../src/shell/shellTelemetryHelpers.ts';
import {
  buildCliProtocolOptions,
  buildLlmProtocolOptions,
} from '../src/stages/engines/cliPresets.ts';
import { buildMethodRoleOverrideFields } from '../src/stages/workshop/methodFields.ts';
import { assertCodeSessionCtxSafe } from '../src/studios/code/useCodeWorktreeState.ts';
import {
  buildWorkspaceCompHistoryKey,
  getCompositionHistoryCounts,
  pushCompositionHistory,
  redoCompositionHistory,
  undoCompositionHistory,
  type CompositionHistoryMap,
} from '../src/studios/video/director/timelineHistory.ts';
import { reloadSingleConflictedSlot } from '../src/studios/video/state/useVideoWorkspace.ts';
import {
  compositionSaveSlot,
  extractSaveConflictMeta,
  flushSave,
  getWorkspaceSaves,
  queueSlotPendingWrite,
} from '../src/studios/video/state/workspaceSaveQueue.ts';

const TESTS_DIR = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(TESTS_DIR, '..', 'src');

function readSrc(relPath: string): string {
  return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

function makeEndpoint(id: string, poolId: string, opts: Partial<PoolEndpoint> = {}): PoolEndpoint {
  return {
    id,
    pool_id: poolId,
    endpoint_kind: {
      kind: 'llm_api',
      protocol: 'openai_compatible',
      base_url: 'https://api.example.com/v1',
    },
    models: ['gpt-6.2-astra'],
    credential_ref: `key_${id}`,
    weight: 100,
    max_concurrency: 4,
    enabled: true,
    ...opts,
  };
}

function makeEmployee(
  id: string,
  name: string,
  roleId: string,
  viewKind: 'code' | 'video',
  workspaceId: string,
): EmployeeRecord {
  return {
    id,
    department_id: `dept_${viewKind}`,
    name,
    persona_prompt: '',
    avatar_kind: viewKind,
    role_id: roleId,
    method_id: null,
    combo_hub_id: null,
    model_hub: {
      primary_track: null,
      step_assignments: [],
      param_priority: 'role',
      usage_priority: { mode: 'matrix' },
    },
    workspace_id: workspaceId,
    view_kind: viewKind,
    status: 'idle',
    sort_order: 1,
    created_at_ms: 1,
    updated_at_ms: 1,
  };
}

function makeComp(id: string, name: string, duration = 8): CompositionDocument {
  return {
    version: 1,
    id,
    name,
    width: 1920,
    height: 1080,
    fps: 30,
    duration,
    sources: {},
    tracks: [],
    layers: [],
  };
}

function makeCanvasDoc(projectId: string): VideoCanvasDocument {
  return {
    version: 1,
    projectId,
    title: projectId,
    rootComposition: 'cuts/main.composition.json',
    viewport: { x: 0, y: 0, k: 1 },
    nodes: [],
    edges: [],
    groups: [],
    comments: [],
    references: [],
    productSources: {},
    updatedAt: '2026-12-08T00:00:00Z',
  };
}

test('React render counts stay invariant across stream_delta updates and unrelated canvas edits', async () => {
  const NavContext = React.createContext<{ activeSpace: string; lang: string }>({
    activeSpace: 'video',
    lang: 'en',
  });
  const StreamContext = React.createContext<string>('');
  const CanvasContext = React.createContext<number>(0);

  let titleBarRenders = 0;
  let centerRouterRenders = 0;
  let transcriptRenders = 0;

  const MemoTitleBar = React.memo(function MemoTitleBar() {
    titleBarRenders += 1;
    const nav = React.useContext(NavContext);
    return React.createElement('header', null, `${nav.activeSpace}-${nav.lang}`);
  });

  const MemoCenterRouter = React.memo(function MemoCenterRouter() {
    centerRouterRenders += 1;
    const nav = React.useContext(NavContext);
    return React.createElement('main', null, nav.activeSpace);
  });

  function TranscriptView() {
    transcriptRenders += 1;
    const delta = React.useContext(StreamContext);
    return React.createElement('div', null, delta);
  }

  function Harness(props: { streamText: string; canvasVersion: number; lang: string }) {
    const navValue = React.useMemo(
      () => ({ activeSpace: 'video', lang: props.lang }),
      [props.lang],
    );
    return React.createElement(
      NavContext.Provider,
      { value: navValue },
      React.createElement(
        CanvasContext.Provider,
        { value: props.canvasVersion },
        React.createElement(
          StreamContext.Provider,
          { value: props.streamText },
          React.createElement(MemoTitleBar),
          React.createElement(MemoCenterRouter),
          React.createElement(TranscriptView),
        ),
      ),
    );
  }

  // Exercise granular store & React render isolation across stream deltas and canvas ticks
  const store = createThreadMessagesStore();
  let streamTick = 0;
  for (let i = 0; i < 10; i++) {
    streamTick += 1;
    store.setMap((prev) => ({ ...prev, thr_1: [] }));
    renderToStaticMarkup(
      React.createElement(Harness, { streamText: `delta_${streamTick}`, canvasVersion: i, lang: 'en' }),
    );
  }
  assert.equal(transcriptRenders, 10);

  // Verify real DOM reconciliation via lightweight document shim + flushSync
  const { flushSync } = await import('react-dom');
  const { createRoot } = await import('react-dom/client');

  type MockNode = {
    nodeType: number;
    nodeName: string;
    textContent: string;
    children: MockNode[];
    parentNode: MockNode | null;
    ownerDocument: unknown;
    style: Record<string, string>;
    nodeValue: string | null;
    namespaceURI: string;
    appendChild: (c: MockNode) => MockNode;
    removeChild: (c: MockNode) => MockNode;
    insertBefore: (c: MockNode, ref: MockNode | null) => MockNode;
    addEventListener: () => void;
    removeEventListener: () => void;
    setAttribute: () => void;
    removeAttribute: () => void;
    hasAttribute: () => boolean;
  };
  const makeNode = (nodeType: number, nodeName: string, doc: unknown): MockNode & { tagName: string } => {
    const node: MockNode & { tagName: string } = {
      nodeType,
      nodeName,
      tagName: nodeName,
      textContent: '',
      children: [],
      parentNode: null,
      ownerDocument: doc,
      style: {},
      nodeValue: null,
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      appendChild(c) {
        c.parentNode = node;
        node.children.push(c);
        return c;
      },
      removeChild(c) {
        node.children = node.children.filter((x) => x !== c);
        c.parentNode = null;
        return c;
      },
      insertBefore(c, ref) {
        c.parentNode = node;
        const idx = ref ? node.children.indexOf(ref) : -1;
        if (idx >= 0) node.children.splice(idx, 0, c);
        else node.children.push(c);
        return c;
      },
      addEventListener() {},
      removeEventListener() {},
      setAttribute() {},
      removeAttribute() {},
      hasAttribute() {
        return false;
      },
    };
    return node;
  };
  const mockDoc: Record<string, unknown> = { nodeType: 9, activeElement: null };
  mockDoc.addEventListener = () => {};
  mockDoc.removeEventListener = () => {};
  mockDoc.createElement = (tag: string) => makeNode(1, tag.toUpperCase(), mockDoc);
  mockDoc.createTextNode = (txt: string) => {
    const n = makeNode(3, '#text', mockDoc);
    n.nodeValue = txt;
    n.textContent = txt;
    return n;
  };
  mockDoc.createComment = (txt: string) => {
    const n = makeNode(8, '#comment', mockDoc);
    n.nodeValue = txt;
    return n;
  };
  const prevDoc = (globalThis as Record<string, unknown>).document;
  const prevWin = (globalThis as Record<string, unknown>).window;
  (globalThis as Record<string, unknown>).document = mockDoc;
  (globalThis as Record<string, unknown>).window = {
    document: mockDoc,
    HTMLIFrameElement: function HTMLIFrameElement() {},
  };
  try {
    titleBarRenders = 0;
    centerRouterRenders = 0;
    transcriptRenders = 0;

    const container = makeNode(1, 'DIV', mockDoc);
    const root = createRoot(container as unknown as Element);
    let updateState!: (s: { streamText: string; canvasVersion: number }) => void;

    function RootDriver() {
      const [s, setS] = React.useState({ streamText: 'init', canvasVersion: 1 });
      updateState = setS;
      return React.createElement(Harness, { ...s, lang: 'en' });
    }

    flushSync(() => root.render(React.createElement(RootDriver)));
    assert.equal(titleBarRenders, 1);
    assert.equal(centerRouterRenders, 1);
    assert.equal(transcriptRenders, 1);

    // Trigger 5 stream_delta + 5 unrelated canvas version updates
    for (let i = 1; i <= 5; i++) {
      flushSync(() => updateState({ streamText: `chunk_${i}`, canvasVersion: 1 + i }));
    }
    assert.equal(titleBarRenders, 1, 'TitleBar must NOT re-render on stream_delta/canvas edits');
    assert.equal(centerRouterRenders, 1, 'CenterStageRouter must NOT re-render on stream_delta/canvas edits');
    assert.equal(transcriptRenders, 6, 'Transcript subtree updates on stream deltas');
    flushSync(() => root.unmount());
  } finally {
    (globalThis as Record<string, unknown>).document = prevDoc;
    (globalThis as Record<string, unknown>).window = prevWin;
  }

  // Also verify memo wrapping & callback stability on real workbench sources
  const routerSrc = readSrc('app/CenterStageRouter.tsx');
  const titleBarSrc = readSrc('shell/TitleBar.tsx');
  const popoversSrc = readSrc('shell/TitleBarPopovers.tsx');
  const approvalActionsSrc = readSrc('app/hooks/useApprovalAndPoolActions.ts');
  assert.match(routerSrc, /export const CenterStageRouter = memo/);
  assert.match(titleBarSrc, /export const TitleBar = memo/);
  assert.match(popoversSrc, /export const OverviewTitleTrigger = memo/);
  assert.match(approvalActionsSrc, /paramsRef\.current = params/);
});

test('Contract parity: cooldown retains full Adaptive [S, B] chain, switchTrack pin/unpin parity, role_overrides, StudioDescriptor slots & dynamic protocols', async () => {
  // 1. Cooldown keeps [S, B] adaptive chain and selects fallback inside Hub chain
  const epS = makeEndpoint('ep_s', 'pool_s', {
    cooldown_until_ms: 9_999_999_999_999,
  });
  const epB = makeEndpoint('ep_b', 'pool_b', { models: ['gpt-6.2-astra'] });
  const cascade = resolveConfigCascade({
    endpoints: [epS, epB],
    globalAutoSubstitute: true,
    roleRoutes: [
      { role_id: 'rust_architect', studio_id: 'code', primary_pool_id: 'pool_s', fallback_pool_ids: ['pool_b'] },
    ],
    comboHubs: [
      {
        id: 'hub_sb',
        name: 'S->B Hub',
        description: '',
        primary_track: {
          track: 'adaptive',
          pool_chain: ['pool_s', 'pool_b'],
          model: 'gpt-6.2-astra',
          reasoning_effort: 'high',
        },
        step_assignments: [],
        param_priority: 'role',
        is_builtin: false,
        created_at_ms: 1,
        updated_at_ms: 1,
      } satisfies ComboHubRecord,
    ],
    methodComboBindings: [],
    thread: {
      studio_id: 'code',
      role_id: 'rust_architect',
      combo_hub_id: 'hub_sb',
      track: {
        track: 'adaptive',
        pool_chain: ['pool_s', 'pool_b'],
        model: 'gpt-6.2-astra',
        reasoning_effort: 'high',
      },
    },
  });
  assert.equal(cascade.effectiveTrack.track, 'adaptive');
  assert.deepEqual(
    cascade.effectiveTrack.track === 'adaptive' ? cascade.effectiveTrack.pool_chain : [],
    ['pool_s', 'pool_b'],
  );
  assert.equal(cascade.substitutedFrom, '↪ 替补 pool_s -> pool_b');

  // 2. switchTrack preview parity: missing thread -> not_found, pin conflict -> conflict, unpin -> matrix
  resetPreviewSimulation();
  await assert.rejects(
    () =>
      switchTrack('thr_does_not_exist', {
        track: 'adaptive',
        pool_chain: ['pool_codex_oauth'],
        model: null,
        reasoning_effort: null,
      }),
    (err: unknown) => err instanceof KernelCommandError && err.code === 'not_found',
  );

  await switchThreadComboHub(
    'thr_code_wt1',
    null,
    undefined,
    { mode: 'pinned', pool_id: 'pool_codex_oauth' },
    'pool_codex_oauth',
  );
  await assert.rejects(
    () =>
      switchTrack('thr_code_wt1', {
        track: 'adaptive',
        pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
        model: 'gpt-5.4',
        reasoning_effort: 'high',
      }),
    (err: unknown) =>
      err instanceof KernelCommandError &&
      err.code === 'conflict' &&
      /pinned_pool_conflict/.test(err.message),
  );
  const unpinned = await switchTrack(
    'thr_code_wt1',
    {
      track: 'adaptive',
      pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
      model: 'gpt-5.4',
      reasoning_effort: 'high',
    },
    true,
  );
  assert.equal(unpinned.pinned_pool_id, null);
  assert.deepEqual(unpinned.usage_priority, { mode: 'matrix' });

  // 3. UpsertUnifiedMethod preserves role_overrides by default & clears when clear_role_overrides=true
  assert.deepEqual(
    buildMethodRoleOverrideFields(
      [{ role_id: 'rust_architect', pool_id: 'pool_1' }],
      false,
    ),
    { role_overrides: [{ role_id: 'rust_architect', pool_id: 'pool_1' }] },
  );
  assert.deepEqual(
    buildMethodRoleOverrideFields(
      [{ role_id: 'rust_architect', pool_id: 'pool_1' }],
      true,
    ),
    { clear_role_overrides: true },
  );

  const catalogBefore = await listUnifiedMethods();
  const baseMethod = catalogBefore[0]!;
  await upsertUnifiedMethod({
    id: 'method_override_test',
    title: 'Override Preserve Test',
    scope: 'code',
    steps_json: baseMethod.versions[0]!.steps.map((s) => ({ ...s })),
    gates_json: baseMethod.versions[0]!.gates.map((g) => ({ ...g })),
    role_overrides: [{ role_id: 'rust_architect', pool_id: 'pool_codex_oauth' }],
  });
  const preserved = await upsertUnifiedMethod({
    id: 'method_override_test',
    title: 'Override Preserve Test v2',
    scope: 'code',
    steps_json: baseMethod.versions[0]!.steps.map((s) => ({ ...s })),
    gates_json: baseMethod.versions[0]!.gates.map((g) => ({ ...g })),
  });
  const latestPreservedVer = preserved.versions.at(-1)!;
  assert.equal(latestPreservedVer.role_overrides?.length, 1);

  const cleared = await upsertUnifiedMethod({
    id: 'method_override_test',
    title: 'Override Preserve Test v3',
    scope: 'code',
    steps_json: baseMethod.versions[0]!.steps.map((s) => ({ ...s })),
    gates_json: baseMethod.versions[0]!.gates.map((g) => ({ ...g })),
    clear_role_overrides: true,
  });
  const latestClearedVer = cleared.versions.at(-1)!;
  assert.deepEqual(latestClearedVer.role_overrides ?? [], []);

  // 4. Extensible StudioDescriptorRegistry custom 3rd Studio + leftSlot/rightSlot rendering
  const disposeResearch = registerStudioDescriptor({
    id: 'research',
    labelZh: '研究实验室',
    labelEn: 'Research Studio',
    crumbRootZh: '研究实验室',
    crumbRootEn: 'Research',
    renderCenterStage: () => React.createElement('div', null, 'Center Research'),
    renderLeftSlot: () => React.createElement('div', null, 'Left Research Slot'),
    renderRightSlot: () => React.createElement('div', null, 'Right Research Slot'),
  });
  try {
    const desc = getStudioDescriptor('research');
    assert.ok(desc);
    assert.match(renderToStaticMarkup(desc!.renderLeftSlot!({ studioId: 'research', kernelConnected: true }) as React.ReactElement), /Left Research Slot/);
    assert.match(renderToStaticMarkup(desc!.renderRightSlot!({ studioId: 'research', kernelConnected: true }) as React.ReactElement), /Right Research Slot/);
  } finally {
    disposeResearch();
  }

  // 5. Dynamic LLM & CLI protocol options driven by BootstrapState descriptors
  assert.ok(Array.isArray(EMPTY_BOOTSTRAP_STATE.llm_protocol_descriptors));
  assert.ok(Array.isArray(EMPTY_BOOTSTRAP_STATE.cli_protocol_descriptors));
  const llmOpts = buildLlmProtocolOptions({
    descriptors: [
      {
        id: 'vertex_ai',
        display_name: 'Google Vertex AI',
        wire_family: 'google_generative_ai',
        supports_responses: false,
        is_builtin: false,
      },
    ],
    lang: 'en',
  });
  assert.equal(llmOpts.some((o) => o.value === 'vertex_ai' && o.label === 'Google Vertex AI'), true);

  const cliOpts = buildCliProtocolOptions({
    descriptors: [
      {
        id: 'mcp_stdio_v2',
        display_name: 'MCP Stdio v2',
        transport: 'stdio_jsonrpc',
        is_builtin: false,
      },
    ],
    lang: 'en',
  });
  assert.equal(cliOpts.some((o) => o.value === 'mcp_stdio_v2' && o.label === 'MCP Stdio v2'), true);
});
