import assert from 'node:assert/strict';
import test from 'node:test';
import type { LlmCallTelemetry, MediaJobTelemetry, ThreadNode, ThreadRecord } from '../src/contracts/os.ts';
import {
  allocateContextDots,
  allocateQuotaDots,
  formatTimecode,
  summarizeCostAttribution,
} from '../src/lib/telemetry-math.ts';
import { forkNodesFrom, listBranchLeaves, traceNodeAncestry } from '../src/lib/thread-tree.ts';

test('allocateContextDots sums strictly to 100 across normal, empty, tiny, and overflow windows', () => {
  const normal = allocateContextDots({
    context_window: 200_000,
    total_tokens: 84_500,
    system_prompt: 4_200,
    studio_guide: 3_100,
    studio_state: 6_400,
    tools_schema: 9_800,
    skills_sop: 2_500,
    subagents: 1_500,
    chat_history: 45_000,
    tool_results: 12_000,
  });
  assert.equal(
    normal.reduce((sum, s) => sum + s.dots, 0),
    100,
  );

  const zeroWindow = allocateContextDots({
    context_window: 0,
    total_tokens: 0,
    system_prompt: 0,
    studio_guide: 0,
    studio_state: 0,
    tools_schema: 0,
    skills_sop: 0,
    subagents: 0,
    chat_history: 0,
    tool_results: 0,
  });
  assert.equal(
    zeroWindow.reduce((sum, s) => sum + s.dots, 0),
    100,
  );
  assert.equal(zeroWindow.at(-1)?.dots, 100);

  const overflow = allocateContextDots({
    context_window: 10_000,
    total_tokens: 15_000,
    system_prompt: 3_000,
    studio_guide: 1_000,
    studio_state: 2_000,
    tools_schema: 2_000,
    skills_sop: 1_000,
    subagents: 1_000,
    chat_history: 3_000,
    tool_results: 2_000,
  });
  assert.equal(
    overflow.reduce((sum, s) => sum + s.dots, 0),
    100,
  );
  assert.equal(overflow.at(-1)?.dots, 0);

  const tinySegments = allocateContextDots({
    context_window: 200_000,
    total_tokens: 180_000,
    system_prompt: 120,
    studio_guide: 80,
    studio_state: 90,
    tools_schema: 110,
    skills_sop: 50,
    subagents: 40,
    chat_history: 179_000,
    tool_results: 510,
  });
  assert.equal(
    tinySegments.reduce((sum, s) => sum + s.dots, 0),
    100,
  );
  for (const seg of tinySegments) {
    if (seg.tokens > 0) {
      assert.ok(seg.dots >= 1, `segment ${seg.key} with ${seg.tokens} tokens should have >= 1 dot`);
    }
  }
  assert.equal(allocateQuotaDots(0), 0);
  assert.equal(allocateQuotaDots(0.01, 20), 1);
  assert.equal(allocateQuotaDots(1, 20), 20);
});

test('formatTimecode follows DESIGN.md MM:SS.d (< 1h) and HH:MM:SS:FF (>= 1h or SMPTE)', () => {
  assert.equal(formatTimecode(0), '00:00.0');
  assert.equal(formatTimecode(75.4), '01:15.4');
  assert.equal(formatTimecode(3600, 30), '01:00:00:00');
  assert.equal(formatTimecode(12.5, 30, true), '00:00:12:15');
});

test('Exit Gate #3: summarizeCostAttribution keeps output_tokens and reasoning_tokens strictly separate and deduplicates dedupe_key', () => {
  const now = 1_700_000_000_000;
  const calls: LlmCallTelemetry[] = [
    {
      id: 'c1',
      dedupe_key: 'resp_1',
      workspace_id: 'ws_vid',
      studio_id: 'video',
      thread_id: 'thr_1',
      parent_thread_id: null,
      deliverable_id: 'deliv_mv',
      workflow_phase: 'edit',
      purpose: 'main',
      track_kind: 'native',
      pool_id: 'pool_api',
      endpoint_id: 'ep_1',
      model: 'gpt-5.4',
      input_tokens: 1000,
      cache_read_tokens: 200,
      cache_write_tokens: 0,
      output_tokens: 300,
      reasoning_tokens: 450,
      ttft_ms: 420,
      stream_duration_ms: 1200,
      stream_tok_per_sec: 85.5,
      context: null,
      cost_usd: 0.05,
      cost_source: 'list_price',
      created_at_ms: now - 1000,
    },
    {
      // Duplicate dedupe_key should be ignored
      id: 'c1_dup',
      dedupe_key: 'resp_1',
      workspace_id: 'ws_vid',
      studio_id: 'video',
      thread_id: 'thr_1',
      parent_thread_id: null,
      deliverable_id: 'deliv_mv',
      workflow_phase: 'edit',
      purpose: 'main',
      track_kind: 'native',
      pool_id: 'pool_api',
      endpoint_id: 'ep_1',
      model: 'gpt-5.4',
      input_tokens: 1000,
      cache_read_tokens: 200,
      cache_write_tokens: 0,
      output_tokens: 300,
      reasoning_tokens: 450,
      ttft_ms: 420,
      stream_duration_ms: 1200,
      stream_tok_per_sec: 85.5,
      context: null,
      cost_usd: 0.05,
      cost_source: 'list_price',
      created_at_ms: now - 1000,
    },
    {
      id: 'c2',
      dedupe_key: 'resp_2',
      workspace_id: 'ws_code',
      studio_id: 'code',
      thread_id: 'thr_2',
      parent_thread_id: null,
      deliverable_id: 'pr_42',
      workflow_phase: null,
      purpose: 'subagent',
      track_kind: 'external_cli',
      pool_id: 'pool_codex',
      endpoint_id: 'codex_1',
      model: 'gpt-6.2-astra',
      input_tokens: 2000,
      cache_read_tokens: 500,
      cache_write_tokens: 0,
      output_tokens: 700,
      reasoning_tokens: 900,
      ttft_ms: 610,
      stream_duration_ms: 2100,
      stream_tok_per_sec: 64.0,
      context: null,
      cost_usd: 0.12,
      cost_source: 'pool_override',
      created_at_ms: now - 500,
    },
  ];

  const media: MediaJobTelemetry[] = [
    {
      job_id: 'm1',
      workspace_id: 'ws_vid',
      studio_id: 'video',
      thread_id: 'thr_1',
      deliverable_id: 'deliv_mv',
      node_id: 'node_gen_1',
      pack: 'generation',
      operation: 'generate_video',
      pool_id: 'pool_media',
      endpoint_id: 'ep_ark',
      driver_id: 'ark',
      model: 'seedance-1.5',
      status: 'completed',
      duration_ms: 4200,
      cost_usd: 0.35,
      output_rel_path: 'clips/shot1.mp4',
      created_at_ms: now - 400,
      finished_at_ms: now - 100,
    },
  ];

  const summary = summarizeCostAttribution(calls, media, 'all', now);
  assert.equal(summary.company.call_count, 2);
  assert.equal(summary.company.output_tokens, 1000);
  assert.equal(summary.company.reasoning_tokens, 1350);
  assert.ok(Math.abs(summary.company.llm_cost_usd - 0.17) < 1e-9);
  assert.ok(Math.abs(summary.company.media_cost_usd - 0.35) < 1e-9);
  assert.ok(Math.abs(summary.company.total_cost_usd - 0.52) < 1e-9);

  const studioSum = summary.byStudio.reduce((s, b) => s + b.total_cost_usd, 0);
  assert.ok(Math.abs(studioSum - summary.company.total_cost_usd) < 1e-9);
});

test('traceNodeAncestry guards cycles and forkNodesFrom clones exact prefix without mutating source', () => {
  const thread: ThreadRecord = {
    id: 'thr_orig',
    workspace_id: 'ws_1',
    studio_id: 'video',
    parent_thread_id: null,
    role_id: 'director',
    title: 'Main Cut',
    active_leaf_id: 'n3',
    track: { track: 'native', pool_id: 'pool_api', model: 'gpt-5.4', reasoning_effort: 'high' },
    ext_session_id: null,
    isolation_ref: null,
    status: 'idle',
    archived: false,
    created_at_ms: 100,
    updated_at_ms: 300,
  };

  const nodes: ThreadNode[] = [
    {
      id: 'n1',
      thread_id: 'thr_orig',
      parent_node_id: null,
      turn_seq: 1,
      kind: 'message',
      payload: { role: 'user', text: 'Plan opening shot' },
      created_at_ms: 101,
    },
    {
      id: 'n2',
      thread_id: 'thr_orig',
      parent_node_id: 'n1',
      turn_seq: 1,
      kind: 'message',
      payload: { role: 'assistant', text: 'Drafted beat 1' },
      created_at_ms: 102,
    },
    {
      id: 'n3',
      thread_id: 'thr_orig',
      parent_node_id: 'n2',
      turn_seq: 2,
      kind: 'message',
      payload: { role: 'user', text: 'Export draft' },
      created_at_ms: 103,
    },
  ];

  assert.deepEqual(
    traceNodeAncestry(nodes, 'n3').map((n) => n.id),
    ['n1', 'n2', 'n3'],
  );
  assert.equal(listBranchLeaves(nodes).length, 1);

  const cycleNodes: ThreadNode[] = [
    { ...nodes[0], parent_node_id: 'n2' },
    nodes[1],
  ];
  assert.equal(traceNodeAncestry(cycleNodes, 'n2').length, 2);

  const { forkedThread, clonedNodes } = forkNodesFrom(
    thread,
    nodes,
    'n2',
    'thr_fork',
    'Alt Opening',
    500,
  );
  assert.equal(forkedThread.parent_thread_id, 'thr_orig');
  assert.equal(clonedNodes.length, 2);
  assert.equal(clonedNodes[0].thread_id, 'thr_fork');
  assert.equal(clonedNodes[1].parent_node_id, clonedNodes[0].id);
  assert.equal(forkedThread.active_leaf_id, clonedNodes[1].id);
  assert.equal(nodes[0].thread_id, 'thr_orig');
});
