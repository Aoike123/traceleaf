import assert from 'node:assert/strict';
import test from 'node:test';
import { flushSave, queueSlotPendingWrite, type DocumentSaveSlot } from '../src/studios/video/state/workspaceSaveQueue.ts';
import { mergeDocument } from '../src/studios/video/state/mergeDocument.ts';
import { restoreQueues, returnQueuedDraft, queueTerminalAction } from '../src/app/hooks/turnQueueStorage.ts';
import { TauriVideoStudioAdapter } from '../src/studios/video/ports/tauriVideoPort.ts';
import { createEmptyCanvas } from '../src/studios/video/ports/videoPortShared.ts';
import { migrateComposerDraft } from '../src/shell/composerFailures.ts';
import { resolveActiveWorkspaceId } from '../src/app/hooks/projectMethodBinding.ts';
import { mockKernel } from './mock-kernel.ts';

test('a queued edit uses the revision confirmed by its immediate predecessor', async () => {
  const slot: DocumentSaveSlot<string> = { hash: 'original' };
  const hashes: Array<string | undefined> = [];
  let release!: () => void;
  const saving = new Promise<void>(resolve => { release = resolve; });
  queueSlotPendingWrite(slot, 'first', async hash => {
    hashes.push(hash);
    await saving;
    return { hash: 'first-revision' };
  });
  const flushed = flushSave(slot);
  await Promise.resolve();
  queueSlotPendingWrite(slot, 'second', async hash => {
    hashes.push(hash);
    return { hash: 'second-revision' };
  });
  release();
  await flushed;
  assert.deepEqual(hashes, ['original', 'first-revision']);
  assert.equal(slot.hash, 'second-revision');
  assert.equal(slot.pending, undefined);
});

test('three-way recovery merges independent fields and refuses overlapping changes', () => {
  const old = { name: 'scene', frame: { x: 10, y: 20 } };
  const local = { ...old, frame: { ...old.frame, x: 15 } };
  const disk = { ...old, frame: { ...old.frame, y: 30 } };
  assert.deepEqual(mergeDocument(old, local, disk), { ...old, frame: { x: 15, y: 30 } });
  assert.throws(() => mergeDocument(old, local, { ...disk, frame: { x: 0, y: 30 } }), /frame\/x/);
});

test('canvas absence, unreadable file, and valid revision take exclusive paths', async t => {
  const adapter = new TauriVideoStudioAdapter();
  const ctx = { workspace_id: 'w', root_path: '/w', thread_id: 'thread-a', role_id: 'video_director', studio_id: 'video' };
  const doc = createEmptyCanvas('w', 'Workspace');
  let snapshot: unknown = { exists: false };
  const calls: Array<{ thread_id: string; name: string }> = [];
  mockKernel(t, (cmd, args) => {
    assert.equal(cmd, 'studio_call_tool');
    const { name } = args.call as { name: string };
    calls.push({ thread_id: (args.ctx as typeof ctx).thread_id, name });
    return { ok: true, content: [name === 'vw_canvas_read' ? { snapshot } : { hash: 'new' }] };
  });
  assert.equal((await adapter.readCanvasWithHash(ctx)).hash, 'missing');
  snapshot = { exists: true, error: 'bad JSON' };
  await assert.rejects(adapter.readCanvasWithHash(ctx), /bad JSON/);
  snapshot = { exists: true, canvas: doc };
  await assert.rejects(adapter.readCanvasWithHash(ctx), /revision/);
  snapshot = { exists: true, canvas: { ...doc, nodes: [null] }, hash: 'a' };
  await assert.rejects(adapter.readCanvasWithHash(ctx), /Invalid canvas/);
  snapshot = { exists: true, canvas: doc, hash: 'a' };
  assert.deepEqual(await adapter.readCanvasWithHash(ctx), { doc, hash: 'a' });
  await adapter.saveCanvas(ctx, doc, 'a');
  await adapter.saveCanvas({ ...ctx, thread_id: 'thread-b' }, doc, 'new');
  assert.deepEqual(calls.slice(-2).map(call => call.thread_id), ['thread-a', 'thread-b']);
});

test('queue restore retains ownership, quarantines uncertain sends and restores text beside an existing draft', t => {
  const item = { id: 'q', text: 'follow up', status: 'queued', studioId: 'code', workspaceId: 'B',
    employeeId: 'owner', threadId: 'thread', isolationRef: 'branch' };
  const restored = restoreQueues(JSON.stringify({ thread: [item, { ...item, id: 'sending', status: 'dispatching' }] }));
  assert.deepEqual(restored.thread[0], item);
  assert.equal(restored.thread[1].status, 'failed');
  assert.deepEqual(restoreQueues('broken JSON'), {});
  const storage = new Map([['meridian:draft:code:B:owner:thread', 'existing']]);
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage');
  Object.defineProperty(globalThis, 'sessionStorage', { configurable: true, value: {
    getItem: (key: string) => storage.get(key), setItem: (key: string, value: string) => storage.set(key, value),
    removeItem: (key: string) => storage.delete(key),
  } });
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, 'window');
  Object.defineProperty(globalThis, 'window', { configurable: true, value: new EventTarget() });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'sessionStorage', previous);
    else Reflect.deleteProperty(globalThis, 'sessionStorage');
    if (previousWindow) Object.defineProperty(globalThis, 'window', previousWindow);
    else Reflect.deleteProperty(globalThis, 'window');
  });
  storage.set('new-branch', 'first turn');
  migrateComposerDraft('new-branch', 'new-thread', 'first turn');
  assert.equal(storage.get('new-thread'), 'first turn');
  assert.equal(storage.has('new-branch'), false);
  storage.set('new-branch', 'another draft');
  migrateComposerDraft('new-branch', 'new-thread', 'edited submission');
  assert.equal(storage.get('new-branch'), 'another draft');
  assert.equal(storage.get('new-thread'), 'edited submission\n\nfirst turn');
  returnQueuedDraft(restored.thread[0], 'thread');
  assert.equal(storage.get('meridian:draft:code:B:owner:thread'), 'existing\n\nfollow up');
});

test('only completed turns advance queued messages', () => {
  assert.equal(queueTerminalAction('completed'), 'advance');
  for (const status of ['failed', 'cancelled', 'interrupted'] as const) {
    assert.equal(queueTerminalAction(status), 'restore-draft');
  }
});

test('explicit project B keeps its method binding across a stale thread from A', () => {
  const tauriWorkspaces = ['A', 'B'].map(id => ({ id, studio_id: 'code', root_path: '/'+id,
    display_name: id, fingerprint: null, created_at_ms: 1, last_opened_ms: 1 }));
  assert.equal(resolveActiveWorkspaceId({ studioId: 'code', selectedCodeWorkspaceId: 'B',
    activeThread: { studio_id: 'code', workspace_id: 'A' }, worktreeLabel: 'main',
    codeProjects: [], tauriWorkspaces }), 'B');
});
