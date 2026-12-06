import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { atomicWrite, err } from './store.ts';
import {
  lookupWorkspaceEntry,
  updateVoiceRebindPin,
  withWorkspacePublication,
  type WorkspaceIndexEntry,
} from './workspace-storage.ts';

export interface VoiceRevisionFile {
  path: string;
  text: string;
  expected: string;
}
export type VoiceRevisionUndo = { op: 'voice-revision'; id: string };

export function validateVoiceRevisionId(id: unknown): asserts id is string {
  if (typeof id !== 'string' || !/^[0-9a-f]{64}$/.test(id)) throw err(400, '配音撤销回执 ID 无效');
}

function validateFiles(files: unknown): asserts files is VoiceRevisionFile[] {
  if (!Array.isArray(files) || !files.length) throw err(409, '配音撤销回执损坏');
  const seen = new Set<string>();
  for (const [i, file] of files.entries()) {
    if (
      !file ||
      typeof file.path !== 'string' ||
      /[\\:\0]/.test(file.path) ||
      file.path
        .split('/')
        .some((p: string) => !p || p === '.' || p === '..' || p.toLowerCase() === '.vw') ||
      !(i === 0 ? /\.voice\.json$/i : /\.composition\.json$/i).test(file.path) ||
      typeof file.text !== 'string' ||
      typeof file.expected !== 'string' ||
      !/^[0-9a-f]{40}$/.test(file.expected) ||
      seen.has(pathKey(file.path))
    )
      throw err(409, '配音撤销回执包含无效文件');
    seen.add(pathKey(file.path));
  }
}

const pathKey = (p: string) =>
  process.platform === 'win32' || process.platform === 'darwin' ? p.toLowerCase() : p;
export const voiceHash = (text: string) => createHash('sha1').update(text).digest('hex');
type Direction = 'edit' | 'undo' | 'redo';
type IntentFile = {
  path: string;
  before: string;
  beforeHash: string;
  after: string;
  afterHash: string;
};
type Intent = {
  version: 1;
  workspaceId: string;
  dir: string;
  generation: number;
  direction: Direction;
  files: IntentFile[];
};
const pendingPath = (state: string) => path.join(state, 'voice-revision.pending.json');
export const voiceEpochFile = 'voice-revision.epoch';
export const hasPendingVoiceRevision = (state: string) => fs.existsSync(pendingPath(state));

function sourceHash(stat: fs.BigIntStats, raw: string) {
  return createHash('sha256')
    .update([stat.dev, stat.ino, stat.birthtimeNs, ''].join('/'))
    .update(raw)
    .digest('hex');
}

// The intent is the same transaction before and after its binding header changes.
function payloadHash({ dir: _dir, generation: _generation, ...payload }: Intent) {
  return createHash('sha256').update(JSON.stringify(payload)).digest('hex');
}

function boundVoiceIntent(state: string, binding: WorkspaceIndexEntry, verify?: () => void) {
  const file = pendingPath(state);
  let stat = fs.lstatSync(file, { throwIfNoEntry: false, bigint: true });
  if (!stat) {
    if (binding.rebindingVoiceHash) throw err(409, '正在迁移的配音修订意图缺失');
    return;
  }
  if (!stat.isFile() || stat.nlink !== 1n) throw err(409, '配音修订意图无效');
  let raw = fs.readFileSync(file, 'utf8');
  let intent: Intent;
  try {
    intent = JSON.parse(raw);
  } catch {
    throw err(409, '配音修订意图无效');
  }
  if (
    intent?.version !== 1 ||
    !['edit', 'undo', 'redo'].includes(intent.direction) ||
    !Array.isArray(intent.files)
  )
    throw err(409, '配音修订意图无效');
  const generation = binding.generation ?? 0;
  const stale = () => err(409, '配音修订的工作区绑定已变化', { code: 'WORKSPACE_BINDING_STALE' });
  if (intent.workspaceId !== binding.workspaceId) throw stale();
  const hash = payloadHash(intent);
  if (binding.rebindingVoiceHash) {
    // An older host may have interrupted migration with only an inode/bytes pin.
    // Upgrade it while the original file is still present and can be authenticated.
    if (!binding.rebindingVoiceSourceHash) {
      if (binding.rebindingVoiceHash !== sourceHash(stat, raw)) throw stale();
      updateVoiceRebindPin(state, binding, { hash, source: binding.rebindingVoiceHash });
    }
    if (binding.rebindingVoiceHash !== hash) throw stale();
  }
  if (intent.dir !== binding.dir || intent.generation !== generation) {
    if (
      intent.dir !== binding.previousDir ||
      intent.generation !== generation - 1 ||
      binding.rebindingVoiceSourceHash !== sourceHash(stat, raw)
    )
      throw stale();
    intent = { ...intent, dir: binding.dir, generation };
    raw = JSON.stringify(intent);
    atomicWrite(file, raw, verify);
    stat = fs.lstatSync(file, { bigint: true });
  }
  return { intent, hash, source: sourceHash(stat, raw) };
}

export function voiceIntentRebindPin(
  state: string,
  binding: WorkspaceIndexEntry,
  verify: () => void,
) {
  const pending = boundVoiceIntent(state, binding, verify);
  return pending && { hash: pending.hash, source: pending.source };
}

function checkedTarget(project: string, rel: string) {
  let file = project;
  const parts = rel.split('/');
  for (const [index, part] of parts.entries()) {
    file = path.join(file, part);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    if (
      !stat ||
      (index === parts.length - 1 ? !stat.isFile() || stat.nlink !== 1 : !stat.isDirectory())
    )
      throw err(409, '配音修订需要普通项目文件：' + rel);
  }
  return file;
}

export function withVoicePublication<T>(
  project: string,
  state: string,
  work: (binding: WorkspaceIndexEntry) => T,
): T {
  const root = path.dirname(path.dirname(state));
  const id = path.basename(state);
  return withWorkspacePublication(root, id, () => {
    const binding = lookupWorkspaceEntry(project, root);
    if (binding?.workspaceId !== id)
      throw err(409, '工作区绑定已变化', { code: 'WORKSPACE_BINDING_STALE' });
    return work(binding);
  });
}

function reconcile(project: string, state: string, intent: Intent, binding: WorkspaceIndexEntry) {
  validateFiles(intent.files.map((f) => ({ path: f.path, text: f.after, expected: f.beforeHash })));
  const currentHash = (file: IntentFile) =>
    voiceHash(fs.readFileSync(checkedTarget(project, file.path), 'utf8'));
  const validate = (file: IntentFile) => {
    if (
      typeof file.before !== 'string' ||
      voiceHash(file.before) !== file.beforeHash ||
      voiceHash(file.after) !== file.afterHash
    )
      throw err(409, '配音修订内容摘要不匹配');
    const current = currentHash(file);
    if (current !== file.beforeHash && current !== file.afterHash)
      throw err(409, '文件在你编辑期间被改过了：' + file.path);
    return current;
  };
  // Validate the whole set before resuming any file. A third-party change leaves the intent intact.
  intent.files.forEach(validate);
  // Readers check both this epoch and the pending intent, including during crash recovery.
  atomicWrite(path.join(state, voiceEpochFile), randomUUID());
  for (const file of intent.files) {
    if (validate(file) === file.afterHash) continue;
    atomicWrite(checkedTarget(project, file.path), file.after, () => {
      validate(file);
    });
  }
  const inverse = intent.files.map((f) => ({
    path: f.path,
    text: f.before,
    expected: f.afterHash,
  }));
  const undo = saveVoiceRevision(state, inverse, intent.direction === 'undo' ? 'redo' : 'undo');
  if (binding.rebindingVoiceHash) updateVoiceRebindPin(state, binding);
  fs.unlinkSync(pendingPath(state));
  return { undo, inverse };
}

// The caller holds the workspace publication lock while resolving a retained intent.
function recoverLocked(project: string, state: string, binding: WorkspaceIndexEntry) {
  const pending = boundVoiceIntent(state, binding);
  if (pending) reconcile(project, state, pending.intent, binding);
}

export function recoverVoiceRevision(project: string, state: string | null) {
  if (state && fs.lstatSync(pendingPath(state), { throwIfNoEntry: false }))
    withVoicePublication(project, state, (binding) => recoverLocked(project, state, binding));
}

export function commitVoiceRevision(
  project: string,
  state: string,
  files: VoiceRevisionFile[],
  direction: Direction,
) {
  return withVoicePublication(project, state, (binding) => {
    recoverLocked(project, state, binding);
    validateFiles(files);
    const changes = files.map((file) => {
      const before = fs.readFileSync(checkedTarget(project, file.path), 'utf8');
      if (voiceHash(before) !== file.expected)
        throw err(409, '文件在你编辑期间被改过了：' + file.path);
      return {
        path: file.path,
        before,
        beforeHash: file.expected,
        after: file.text,
        afterHash: voiceHash(file.text),
      };
    });
    const intent: Intent = {
      version: 1,
      workspaceId: binding.workspaceId,
      dir: binding.dir,
      generation: binding.generation ?? 0,
      direction,
      files: changes,
    };
    atomicWrite(pendingPath(state), JSON.stringify(intent));
    return reconcile(project, state, intent, binding);
  });
}

function historyDir(state: string, create: boolean) {
  const dir = path.join(state, 'voice-undo');
  if (!fs.lstatSync(state).isDirectory()) throw err(409, '工作区目录无效');
  if (create) fs.mkdirSync(dir, { recursive: true });
  if (!fs.lstatSync(dir).isDirectory()) throw err(409, '配音撤销回执目录无效');
  return dir;
}

const digest = (text: string) => createHash('sha256').update(text).digest('hex');

export function saveVoiceRevision(
  state: string,
  files: VoiceRevisionFile[],
  direction: 'undo' | 'redo' = 'undo',
): VoiceRevisionUndo {
  validateFiles(files);
  const text = JSON.stringify({ version: 2, direction, files }),
    id = digest(text);
  atomicWrite(path.join(historyDir(state, true), id + '.json'), text);
  return { op: 'voice-revision', id };
}

export function readVoiceReceipt(
  state: string,
  id: unknown,
): { files: VoiceRevisionFile[]; direction: 'undo' | 'redo' } {
  validateVoiceRevisionId(id);
  const file = path.join(historyDir(state, false), id + '.json');
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if (!stat || !stat.isFile() || stat.nlink !== 1) throw err(404, '配音撤销回执不存在');
  const text = fs.readFileSync(file, 'utf8');
  if (digest(text) !== id) throw err(409, '配音撤销回执损坏');
  const data = JSON.parse(text);
  const legacy = Array.isArray(data);
  if (!legacy && (data?.version !== 2 || !['undo', 'redo'].includes(data.direction)))
    throw err(409, '配音修订回执损坏');
  const files: unknown = legacy ? data : data.files;
  validateFiles(files);
  return { files, direction: legacy ? 'undo' : data.direction };
}

export function readVoiceRevision(state: string, id: unknown): VoiceRevisionFile[] {
  return readVoiceReceipt(state, id).files;
}
