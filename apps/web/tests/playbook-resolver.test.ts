import assert from 'node:assert/strict';
import test from 'node:test';
import type { LlmCallTelemetry, ResolveRoleRequest, ScopeBinding } from '../src/contracts/os.ts';
import {
  BUILTIN_METHODS, BUILTIN_ROLE_PROFILES, diffMethodVersions, resolveRoleBinding, versionForLaunch,
} from '../src/lib/playbook-resolver.ts';
import { createInitialPreviewState, createPlaybookPreview } from '../src/lib/preview-data.ts';
import * as ipc from '../src/lib/bridge.ts';

const role_id = 'coder';
const workspace: ScopeBinding = { kind: 'workspace', id: 'ws', tier_id: 'budget' };
const account: ScopeBinding = { kind: 'account', id: 'acct', tier_id: 'flagship' };
const method = { id: 'example', version: 1, role_overrides: [{ role_id, tier_id: 'balanced' as const }] };
const resolve = (overrides: Omit<ResolveRoleRequest, 'role_id'> = {}) => resolveRoleBinding({ role_id, ...overrides });

test('global profile defaults to Balanced and all three tiers bind every versioned step', () => {
  assert.equal(resolve().source, 'global');
  assert.equal(resolve().tier_id, 'balanced');
  assert.deepEqual(BUILTIN_ROLE_PROFILES.map((p) => p.display_name), ['Flagship', 'Balanced', 'Budget']);
  assert.deepEqual(BUILTIN_METHODS.map((m) => m.id), ['mcn-short-video-v1', 'code-crud-feature-v1']);
  for (const profile of BUILTIN_ROLE_PROFILES) {
    for (const m of BUILTIN_METHODS) {
      for (const v of m.versions) {
        for (const step of v.steps) {
          const b = resolveRoleBinding({ role_id: step.owner_role, global_tier: profile.id });
          assert.equal(b.source, 'global');
          assert.equal(b.tier_id, profile.id);
          assert.ok(b.primary_pool_id && b.model);
        }
        assert.ok(v.gates.every((g) => v.steps.some((s) => s.id === g.after_step)));
      }
    }
  }
});

test('workspace and account override global; scope priority wins and account breaks ties', () => {
  assert.equal(resolve({ global_tier: 'flagship', scopes: [workspace] }).tier_id, 'budget');
  assert.equal(resolve({ scopes: [workspace] }).source, 'workspace');
  assert.equal(resolve({ scopes: [account] }).source, 'account');
  for (const scopes of [[workspace, account], [account, workspace]]) {
    assert.equal(resolve({ scopes }).tier_id, 'flagship');
    assert.equal(resolve({ scopes }).source, 'account');
  }
  assert.equal(resolve({ scopes: [account, { ...workspace, priority: 1 }] }).tier_id, 'budget');
});

test('matching scope role override takes precedence over the scope tier', () => {
  const binding = resolve({ scopes: [{ ...workspace, role_overrides: [{ role_id, tier_id: 'flagship' }] }] });
  assert.equal(binding.source, 'workspace');
  assert.equal(binding.tier_id, 'flagship');
});

test('method role_overrides win against either scope; a matching run wins against all three levels', () => {
  for (const scope of [workspace, account]) {
    const b = resolve({ global_tier: 'budget', scopes: [scope], method });
    assert.equal(b.tier_id, 'balanced');
    assert.equal(b.source, 'method');
    const run = resolve({ global_tier: 'balanced', scopes: [scope], method, run_override: { role_id, tier_id: 'budget' } });
    assert.equal(run.tier_id, 'budget');
    assert.equal(run.source, 'run');
    assert.equal(run.model, resolve({ global_tier: 'budget' }).model);
  }
});

test('unmatched and empty overrides fall through without claiming attribution', () => {
  const scoped = resolve({ scopes: [workspace] });
  assert.deepEqual(resolve({ scopes: [workspace], method: { ...method, role_overrides: [{ role_id: 'other', tier_id: 'flagship' }] },
    run_override: { role_id } }), scoped);
  assert.deepEqual(resolve({ method, run_override: { role_id: 'other', tier_id: 'budget' } }), resolve({ method }));
  assert.deepEqual(resolve({ scopes: [{ kind: 'account', id: 'empty' }] }), resolve());
});

test('sparse overrides inherit other fields; selecting a tier installs its complete route', () => {
  const scoped: ScopeBinding = { ...workspace, role_overrides: [
    { role_id, pool_id: 'custom', model: 'custom-model', sandbox: 'read-only', require_human_confirm: true },
  ] };
  const sparse = resolve({ scopes: [scoped], run_override: { role_id, require_human_confirm: false } });
  assert.equal(sparse.source, 'run');
  assert.equal(sparse.primary_pool_id, 'custom');
  assert.equal(sparse.model, 'custom-model');
  assert.equal(sparse.sandbox, 'read-only');
  assert.equal(sparse.require_human_confirm, false);
  const tier = resolve({ scopes: [scoped], method });
  assert.deepEqual(tier, { ...resolve({ global_tier: 'balanced' }), source: 'method' });
  assert.equal(resolve({ run_override: { role_id, pool_id: 'custom' } }).model, null);
});

test('one run cannot mutate its method, shared profile or another run', () => {
  const base = resolve({ method });
  const profilesBefore = structuredClone(BUILTIN_ROLE_PROFILES);
  const override = resolve({ method, run_override: { role_id, tier_id: 'flagship', pool_id: 'pool_api_sticky' } });
  assert.ok(!override.fallback_pool_ids.includes(override.primary_pool_id));
  assert.deepEqual(resolve({ method }), base);
  assert.deepEqual(BUILTIN_ROLE_PROFILES, profilesBefore);
  assert.throws(() => resolveRoleBinding({ role_id: 'missing' }), /缺少职责/);
});

test('rollouts require human approval and keep immutable snapshots and launched versions', () => {
  const store = createPlaybookPreview();
  const initial = store.methods().find((m) => m.scope === 'code')!;
  const snapshots = structuredClone(initial.versions);
  const request = { workspace_id: 'ws', worktree_id: 'wt', instruction: 'Add a customer', method_id: initial.id, version: 1 };
  const stable = store.launch(request);
  const proposal = store.attentions(false).find((a) => a.payload_json.method_id === initial.id)!;
  store.resolveAttention(proposal.id, { approved: false });
  assert.equal(versionForLaunch(store.methods().find((m) => m.id === initial.id)!), 1);
  const approved = store.requestChange(initial.id, 'canary', 2);
  store.resolveAttention(approved.id, { approved: true });
  for (let i = 0; i < 3; i++) assert.equal(store.launch({ ...request, version: 2 }).version, 2);
  assert.throws(() => store.launch({ ...request, version: 2 }), /版本已变化/);
  assert.equal(store.launch(request).version, 1);
  const rollback = store.requestChange(initial.id, 'rollback', 1);
  store.resolveAttention(rollback.id, { approved: true });
  const final = store.methods().find((m) => m.id === initial.id)!;
  assert.equal(final.canary, null);
  assert.deepEqual(final.versions, snapshots);
  assert.equal(stable.version, 1);
  assert.ok(diffMethodVersions(snapshots[0], snapshots[1]).some((d) => d.label.startsWith('门禁')));
});

test('offline bridge shares import status, enforces the budget cap and keeps digest tokens separate', async () => {
  const inventory = await ipc.scanLegacyAssets();
  assert.equal(inventory.source, '~/.video-workbench');
  const id = inventory.entries[0].id;
  await ipc.importLegacyAssets([id]);
  const once = await ipc.scanLegacyAssets();
  assert.equal(once.entries.find((e) => e.id === id)?.imported, true);
  assert.deepEqual(await ipc.importLegacyAssets([id]), once);
  const account = (await ipc.listAccounts()).find((a) => a.frozen)!;
  await assert.rejects(ipc.setAccountCircuitBreaker(account.id, false), /硬上限/);
  const gate = (await ipc.listAttentionQueue()).find((i) => i.payload_json.gate === 'budget')!;
  await ipc.resolveAttentionItem(gate.id, { approved: true });
  assert.equal((await ipc.listAccounts()).find((a) => a.id === account.id)?.frozen, false);
  for (const d of await ipc.listCeoDigest()) {
    assert.equal(d.output_tokens, 0);
    assert.equal(d.reasoning_tokens, 0);
  }
  const report = await ipc.evaluateQaGate('spring-launch-60s', 'mcn-short-video-v1', 2);
  assert.equal(report.score, report.rubric.reduce((sum, r) => sum + r.score, 0));
  assert.equal(report.decision, 'needs_review');
});

test('new IPC reads and resolution use the native command and propagate kernel failures', async () => {
  const calls: Array<[string, unknown]> = [];
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const sample = resolve();
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { __TAURI_INTERNALS__: {
    invoke: async (cmd: string, args: unknown) => {
      calls.push([cmd, args]);
      if (cmd === 'resolve_role_binding') return sample;
      if (cmd === 'evaluate_qa_gate') throw new Error('missing deliverable');
      return [];
    },
  } } });
  try {
    await ipc.listRoleProfiles(); await ipc.listUnifiedMethods();
    assert.equal(await ipc.resolveRoleBinding({ role_id }), sample);
    await ipc.listAccounts(); await ipc.listDeptTickets(); await ipc.listCeoDigest();
    await assert.rejects(ipc.evaluateQaGate('project', 'method', 2), /missing deliverable/);
    assert.deepEqual(calls, [
      ['list_role_profiles', {}], ['list_unified_methods', {}], ['resolve_role_binding', { request: { role_id } }],
      ['list_accounts', {}], ['list_dept_tickets', {}], ['list_ceo_digest', {}],
      ['list_accounts', {}], ['get_bootstrap_state', {}],
      ['evaluate_qa_gate', { projectId: 'project', methodId: 'method', version: 2 }],
    ]);
  } finally {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else Reflect.deleteProperty(globalThis, 'window');
  }
});

test('native QA probes the latest completed project render and submits the mapped measurements', async () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const calls: string[] = [];
  const submitted: unknown[] = [];
  let available = true;
  const target = { workspace_id: 'video', deliverable_id: 'cut', status: 'completed' };
  const report = { score: 45, threshold: 80, decision: 'needs_review', rubric: [] };
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { __TAURI_INTERNALS__: {
    invoke: async (command: string, args: { studioId?: string; ctx: { workspace_id: string }; call: { name: string; arguments: unknown } }) => {
      if (command === 'list_accounts') return [{ calendar: [{ project_id: 'cut',
        run: { workspace_id: 'video', method_id: 'method', version: 2 } }] }];
      if (command === 'get_bootstrap_state') return {
        workspaces: [{ id: 'other', studio_id: 'video' }, { id: 'video', studio_id: 'video', root_path: 'D:/cut' }],
        threads: [{ id: 'other-thread', studio_id: 'video', workspace_id: 'other' }],
      };
      if (command === 'evaluate_qa_gate') {
        submitted.push(args);
        return report;
      }
      assert.equal(command, 'studio_call_tool');
      assert.equal(args?.studioId, 'video');
      assert.equal(args.ctx.workspace_id, 'video');
      calls.push(args.call.name);
      if (args.call.name === 'vw_export_status') return { ok: true, content: [{ jobs: [
        { ...target, output_rel_path: 'exports/old.mp4', finished_at_ms: 1 },
        { ...target, output_rel_path: 'exports/new.mp4', finished_at_ms: 2 },
        { ...target, workspace_id: 'other', output_rel_path: 'wrong.mp4', finished_at_ms: 9 },
        { ...target, status: 'running', output_rel_path: 'pending.mp4', finished_at_ms: 9 },
        { ...target, deliverable_id: 'elsewhere', output_rel_path: 'other.mp4', finished_at_ms: 9 },
      ] }] };
      assert.equal(args.call.name, 'vw_probe_qa_metrics');
      assert.deepEqual(args.call.arguments, { media_path: 'exports/new.mp4' });
      if (!available) throw new Error('probe unavailable');
      return { ok: true, content: [{ exists: true, probeSource: 'sidecar', width: 1080, height: 1920,
        lufsIntegrated: -16.2, blackFrameRatio: 0, subtitleCoverageRatio: null, resolutionOk: true }] };
    },
  } } });
  try {
    assert.equal(await ipc.evaluateQaGate('cut', 'method', 2), report);
    const ids = { projectId: 'cut', methodId: 'method', version: 2 };
    assert.deepEqual(submitted[0], { ...ids, metrics: { deliverable_id: 'cut', hook_quality_score: null,
      integrated_lufs: -16.2, black_frame_ratio: 0, subtitle_coverage: null, actual_width: 1080,
      actual_height: 1920, probe_resolution_ok: true, metadata_unchecked: true } });
    available = false;
    assert.equal(await ipc.evaluateQaGate('cut', 'method', 2), report);
    assert.deepEqual(submitted[1], ids);
    assert.deepEqual(calls, ['vw_export_status', 'vw_probe_qa_metrics', 'vw_export_status', 'vw_probe_qa_metrics']);
  } finally {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else Reflect.deleteProperty(globalThis, 'window');
  }
});

test('native QA probes the recorded workspace artifact after the render queue is empty', async () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const scopes: string[] = [];
  const report = { score: 0, threshold: 80, decision: 'needs_review', rubric: [] };
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { __TAURI_INTERNALS__: {
    invoke: async (cmd: string, args: { studioId?: string; ctx: { workspace_id: string }; call: { name: string; arguments: unknown }; metrics?: Record<string, unknown> }) => {
      if (cmd === 'list_accounts') return [];
      if (cmd === 'get_bootstrap_state') return {
        workspaces: ['active', 'recorded'].map((id) => ({ id, studio_id: 'video', root_path: id })),
        threads: [],
      };
      if (cmd === 'evaluate_qa_gate') {
        if (!args.metrics) return { ...report, artifact: { workspace_id: 'recorded', relative_path: 'exports/uuid.mp4' } };
        assert.equal(args.metrics.probe_resolution_ok, false);
        assert.equal(args.metrics.actual_width, 320);
        return report;
      }
      assert.equal(cmd, 'studio_call_tool');
    assert.equal(args?.studioId, 'video');
      scopes.push(args.ctx.workspace_id);
      if (args.call.name === 'vw_export_status') return { ok: true, content: [{ jobs: [] }] };
      assert.equal(args.call.name, 'vw_probe_qa_metrics');
      assert.deepEqual(args.call.arguments, { media_path: 'exports/uuid.mp4' });
      return { ok: true, content: [{ exists: true, width: 320, height: 180, lufsIntegrated: null,
        blackFrameRatio: null, subtitleCoverageRatio: null, resolutionOk: false }] };
    },
  } } });
  try {
    assert.equal(await ipc.evaluateQaGate('cut', 'method', 1), report);
    assert.deepEqual(scopes, ['active', 'recorded']);
  } finally {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else Reflect.deleteProperty(globalThis, 'window');
  }
});

test('history model attribution never reports reasoning as output, even for repeated ledger samples', () => {
  const sample: LlmCallTelemetry = { ...createInitialPreviewState().llmCalls[0],
    input_tokens: 0, cache_read_tokens: 0, output_tokens: 10, reasoning_tokens: 90 };
  const [row] = ipc.buildTauriHistoryFixture(null, { calls: [sample, sample] }).models;
  assert.equal(row.tokens, 100);
  assert.equal(row.outputPct, 10);
  assert.equal(row.reasoningPct, 90);
});

test('legacy IPC scans read-only and imports by content hash in the registered video session', async () => {
  const hash = 'a'.repeat(64);
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const calls: string[] = [];
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { __TAURI_INTERNALS__: {
    invoke: async (cmd: string, args: { studioId?: string; ctx: { workspace_id: string; thread_id: string }; call: { name: string; arguments: unknown } }) => {
      if (cmd === 'get_bootstrap_state') return {
        workspaces: [{ id: 'ws-video', studio_id: 'video', root_path: 'D:/video' }],
        threads: [{ id: 'video-thread', studio_id: 'video', workspace_id: 'ws-video', role_id: 'director', archived: false }],
      };
      assert.equal(cmd, 'studio_call_tool');
    assert.equal(args?.studioId, 'video');
      assert.equal(args.ctx.workspace_id, 'ws-video');
      assert.equal(args.ctx.thread_id, 'video-thread');
      calls.push(args.call.name);
      if (args.call.name === 'vw_import_legacy_item') {
        assert.deepEqual(args.call.arguments, { sha256: hash });
        return { ok: true, content: [{ imported: false, skippedDuplicate: true, sha256: hash }] };
      }
      assert.deepEqual(args.call.arguments, { dedupe_by_hash: true });
      return { ok: true, content: [{ legacyRootDir: '~/.video-workbench', methods: [],
        assets: [{ id: 'board', kind: 'asset', relPath: 'assets/board.json', sha256: hash }] }] };
    },
  } } });
  try {
    const scan = await ipc.scanLegacyAssets();
    assert.equal(scan.entries[0].imported, false);
    assert.deepEqual(calls, ['vw_scan_legacy_library']);
    const result = await ipc.importLegacyAssets([scan.entries[0].id, scan.entries[0].id]);
    assert.equal(result.entries[0].imported, true);
    assert.deepEqual(calls, ['vw_scan_legacy_library', 'vw_import_legacy_item', 'vw_scan_legacy_library']);
  } finally {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else Reflect.deleteProperty(globalThis, 'window');
  }
});

test('preview render queue applies the global limit and lets the director cancel only queued work', () => {
  const store = createPlaybookPreview();
  assert.throws(() => store.enqueueRender('ai-brief-main'), /已熔断/);
  const project = 'spring-launch-60s';
  store.enqueueRender(project);
  store.enqueueRender(project);
  const jobs = store.enqueueRender(project);
  assert.deepEqual(jobs.map((j) => j.state), ['running', 'running', 'queued']);
  assert.throws(() => store.cancelRender(jobs[0].id), /只能撤销排队/);
  assert.equal(store.cancelRender(jobs[2].id)[2].state, 'cancelled');
});
