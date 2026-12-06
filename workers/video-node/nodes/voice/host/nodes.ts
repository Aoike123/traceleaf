import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { buffer } from 'node:stream/consumers';
import { compareSpeech, editVoice, timing, validateVoice } from '../shared/voice.ts';
import type { VoiceAudio, VoiceDocument } from '../shared/voice.ts';
import { decode, peaks, RATE, wav } from './audio.ts';
import { planVoiceAudioInCompositions } from '../../composition/host/storage/root.ts';
import type { ProviderWarning } from '../../../src/shared/provider-runtime.ts';
import {
  voiceEpochFile,
  voiceHash,
  workspaceStorage,
  type VoiceRevisionFile,
  type WorkspaceStoragePort,
} from '../../composition/host/storage/workspace.ts';
import type { VoiceLeaseHolder, VoiceLockHit, VoiceNodesContext, VoiceSpace } from './types.ts';

export type VoiceRevisionUndo = { op: 'voice-revision'; id: string };

function openVerifiedFile(abs: string, expectedStat: fs.BigIntStats): { fd: number } {
  if (
    expectedStat.isSymbolicLink() ||
    !expectedStat.isFile() ||
    expectedStat.nlink !== 1n
  ) {
    fail(403, '文件不允许符号链接或硬链接');
  }
  const fd = fs.openSync(abs, fs.constants.O_RDONLY);
  try {
    const actual = fs.fstatSync(fd, { bigint: true });
    if (
      actual.dev !== expectedStat.dev ||
      actual.ino !== expectedStat.ino ||
      actual.size !== expectedStat.size ||
      actual.mtimeMs !== expectedStat.mtimeMs ||
      actual.ctimeNs !== expectedStat.ctimeNs
    ) {
      fail(409, '音频文件在读取期间发生变化');
    }
    return { fd };
  } catch (e) {
    fs.closeSync(fd);
    throw e;
  }
}

function atomicWrite(file: string, content: Buffer | string, beforeRename?: () => void): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const tmp = path.join(path.dirname(file), `.tmp-${randomUUID()}`);
  try {
    fs.writeFileSync(tmp, content, { flag: 'wx' });
    beforeRename?.();
    fs.renameSync(tmp, file);
  } catch (e) {
    fs.rmSync(tmp, { force: true });
    throw e;
  }
}

function acquireFileLock(
  file: string,
  onBusy: () => Error,
): (() => void) & { assertOwned: () => void } {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const token = randomUUID();
  const payload = JSON.stringify({ pid: process.pid, token, at: Date.now() });
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const fd = fs.openSync(file, fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_WRONLY);
      try {
        fs.writeSync(fd, payload);
      } finally {
        fs.closeSync(fd);
      }
      const assertOwned = () => {
        const cur = JSON.parse(fs.readFileSync(file, 'utf8')) as { token?: string };
        if (cur.token !== token) fail(409, '声音锁已被接管');
      };
      const release = (() => {
        try {
          const cur = JSON.parse(fs.readFileSync(file, 'utf8')) as { token?: string };
          if (cur.token === token) fs.rmSync(file, { force: true });
        } catch (err) {
          if ((err as NodeJS.ErrnoException)?.code !== 'ENOENT') throw err;
        }
      }) as (() => void) & { assertOwned: () => void };
      release.assertOwned = assertOwned;
      return release;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code;
      if (code !== 'EEXIST') throw error;
      try {
        const existing = JSON.parse(fs.readFileSync(file, 'utf8')) as { pid?: number };
        if (typeof existing.pid === 'number' && existing.pid > 0) {
          try {
            process.kill(existing.pid, 0);
            throw onBusy();
          } catch (killErr) {
            if ((killErr as NodeJS.ErrnoException)?.code !== 'ESRCH') throw killErr;
            fs.rmSync(file, { force: true });
            continue;
          }
        }
      } catch (readErr) {
        if ((readErr as { status?: number })?.status === 409) throw readErr;
      }
      throw onBusy();
    }
  }
  throw onBusy();
}

function saveVoiceRevision(state: string, files: VoiceRevisionFile[]): VoiceRevisionUndo {
  const payload = JSON.stringify({ version: 1, direction: 'undo', files });
  const id = createHash('sha256').update(payload).digest('hex');
  const receiptFile = path.join(state, 'voice-receipts', id + '.json');
  atomicWrite(receiptFile, payload);
  return { op: 'voice-revision', id };
}

function readVoiceReceipt(
  state: string,
  id: unknown,
): { files: VoiceRevisionFile[]; direction: 'edit' | 'undo' | 'redo' } {
  if (typeof id !== 'string' || !/^[0-9a-f]{64}$/.test(id)) {
    fail(400, '配音撤销回执 ID 无效');
  }
  const receiptFile = path.join(state, 'voice-receipts', id + '.json');
  if (!fs.existsSync(receiptFile)) fail(404, '配音撤销回执不存在');
  const parsed = JSON.parse(fs.readFileSync(receiptFile, 'utf8')) as {
    files?: VoiceRevisionFile[];
    direction?: 'edit' | 'undo' | 'redo';
  };
  if (!Array.isArray(parsed?.files) || !parsed.files.length) fail(409, '配音撤销回执损坏');
  return { files: parsed.files, direction: parsed.direction ?? 'undo' };
}

function commitVoiceRevision(
  dir: string,
  state: string,
  files: VoiceRevisionFile[],
  _direction: 'edit' | 'undo' | 'redo',
): { inverse: VoiceRevisionFile[] } {
  const realDir = fs.realpathSync(path.resolve(dir));
  const inverse: VoiceRevisionFile[] = [];
  const beforeTexts: Array<{ abs: string; before: string }> = [];
  for (const file of files) {
    const abs = path.resolve(realDir, file.path);
    if (abs !== realDir && !abs.startsWith(realDir + path.sep)) {
      fail(403, `路径越界：${file.path}`);
    }
    const before = fs.readFileSync(abs, 'utf8');
    if (voiceHash(before) !== file.expected) {
      fail(409, `文件已被外部修改：${file.path}`);
    }
    beforeTexts.push({ abs, before });
  }
  for (let i = 0; i < files.length; i++) {
    const file = files[i];
    const { abs, before } = beforeTexts[i];
    atomicWrite(abs, file.text);
    inverse.push({ path: file.path, text: before, expected: voiceHash(file.text) });
  }
  atomicWrite(path.join(state, voiceEpochFile), randomUUID());
  return { inverse };
}

interface VoiceJob {
  id: string;
  dir: string;
  path: string;
  status: string;
  completed: number;
  total: number;
  failed: string[];
  warnings?: ProviderWarning[];
  error: string | undefined;
  undo: VoiceRevisionUndo[];
  controller: AbortController;
  work: Promise<void> | null;
}

interface LoadedVoice {
  rel: string;
  doc: VoiceDocument;
  revision: string;
}

interface PreparedAudio {
  audio: VoiceAudio;
  data: Buffer;
}

function fail(status: number, message: string, code?: string): never {
  throw Object.assign(new Error(message), { status, code });
}
const errorMessage = (e: unknown): string => (e instanceof Error ? e.message : String(e));
const hash = (b: Buffer) => createHash('sha256').update(b).digest('hex');
const assetKey = (rel: string) =>
  process.platform === 'win32' ? String(rel || '').toLowerCase() : String(rel || '');
const dirKey = (dir: string) => {
  const resolved = path.resolve(String(dir || ''));
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};
const sameDir = (a: string, b: string) => {
  if (!a || !b) return false;
  try {
    return dirKey(a) === dirKey(b);
  } catch {
    return false;
  }
};
const activeKey = (dir: string, rel: string) => `${dirKey(dir)}:${assetKey(rel)}`;
const pendingReleases = new Map<string, () => void>();

function releaseVoiceClaim(file: string, release: () => void, delaysMs: readonly number[]) {
  let timer: NodeJS.Timeout | undefined;
  function unlock() {
    try {
      release();
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    clearTimeout(timer);
    pendingReleases.delete(file);
  }
  function retry(error: unknown, attempt: number) {
    const code = (error as NodeJS.ErrnoException).code;
    if ((code !== 'EPERM' && code !== 'EBUSY') || attempt >= 10 || !delaysMs.length) return;
    const delay = delaysMs[Math.min(attempt, delaysMs.length - 1)];
    timer = setTimeout(() => {
      timer = undefined;
      try {
        unlock();
      } catch (error) {
        retry(error, attempt + 1);
      }
    }, delay).unref();
  }
  try {
    unlock();
  } catch (error) {
    // A local claimant can still retry immediately, including after the backoff is exhausted.
    pendingReleases.set(file, unlock);
    retry(error, 0);
    throw error;
  }
}

function safe(file: string, directory = false) {
  for (let at = path.resolve(file); ; at = path.dirname(at)) {
    const stat = fs.lstatSync(at, { throwIfNoEntry: false });
    if (
      stat &&
      (stat.isSymbolicLink() ||
        (stat.isFile() && stat.nlink !== 1) ||
        (!stat.isFile() && !stat.isDirectory()))
    )
      fail(403, '声音文件不允许链接或特殊文件');
    if (stat && at === path.resolve(file) && (directory ? !stat.isDirectory() : !stat.isFile()))
      fail(403, '声音路径类型无效');
    if (path.dirname(at) === at) break;
  }
}
export function pruneVoiceStaging(dir: string) {
  safe(dir, true);
  if (!fs.existsSync(dir)) return;
  const entries = fs.readdirSync(dir, { withFileTypes: true });
  if (!entries.some((entry) => entry.isFile() && entry.name.endsWith('.wav'))) return;
  for (const entry of entries) {
    if (!entry.isFile() || !/^[0-9a-f]{64}\.json$/.test(entry.name)) continue;
    try {
      const lock = path.join(dir, entry.name);
      safe(lock);
      const { pid, token } = JSON.parse(fs.readFileSync(lock, 'utf8'));
      if (
        !Number.isInteger(pid) ||
        pid <= 0 ||
        pid > 0x7fffffff ||
        typeof token !== 'string' ||
        !/^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(token)
      )
        continue;
      try {
        process.kill(pid, 0);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ESRCH') continue;
        const staging = path.join(dir, token + '.wav');
        safe(staging);
        fs.rmSync(staging, { force: true });
      }
    } catch {
      // A concurrent owner may have already replaced or removed the claim.
    }
  }
}

export function createVoiceNodes(
  vw: VoiceNodesContext & { workspace: VoiceNodesContext['workspace'] & WorkspaceStoragePort },
  releaseRetryDelaysMs: readonly number[] = [200, 500, 1_000, 2_000, 5_000],
) {
  const jobs = new Map<string, VoiceJob>(),
    active = new Map<string, string>(),
    cache = new Map<string, number[]>();
  const checkNodePath = (space: VoiceSpace, file: unknown, mustExist = true) => {
    if (
      typeof file !== 'string' ||
      path.isAbsolute(file) ||
      /[\\:\0]/.test(file) ||
      file.split('/').some((p) => !p || p === '..' || p === '.') ||
      !file.endsWith('.voice.json')
    )
      fail(400, 'path 必须是项目相对的 *.voice.json');
    const rel = space.fs.norm(file);
    if (mustExist) safe(space.fs.abs(rel));
    else safe(path.dirname(space.fs.abs(rel)), true);
    return rel;
  };
  const nodePath = (space: VoiceSpace, file: unknown) => checkNodePath(space, file, true);
  const directory = (rel: string) => rel.slice(0, -5);
  const mediaPath = (space: VoiceSpace, rel: string, audioItem: VoiceAudio) => {
    const target = path.posix.join(path.posix.dirname(rel), audioItem.file),
      parent = directory(rel);
    if (
      !assetKey(target).startsWith(assetKey(parent) + '/') ||
      assetKey(path.posix.dirname(target)) !== assetKey(parent)
    )
      fail(403, '音频文件必须在节点同名目录中');
    const abs = space.fs.abs(target);
    safe(abs);
    return { target, abs };
  };
  function loaded(space: VoiceSpace, raw: unknown): LoadedVoice {
    const rel = nodePath(space, raw),
      abs = space.fs.abs(rel);
    if (!space.fs.exists(rel)) fail(404, '声音文件不存在');
    let st: fs.Stats;
    try {
      st = fs.statSync(abs);
    } catch (e: unknown) {
      if ((e as NodeJS.ErrnoException)?.code === 'ENOENT') fail(404, '声音文件不存在');
      throw e;
    }
    if (st.size > 1024 * 1024) fail(413, '声音文件超过 1 MiB');
    const result = space.fs.readText(rel),
      doc = validateVoice(JSON.parse(result.text));
    for (const audioItem of [doc.audio, ...doc.sentences.map((s) => s.audio)].filter(
      (a): a is VoiceAudio => Boolean(a),
    ))
      mediaPath(space, rel, audioItem);
    return { rel, doc, revision: result.hash };
  }
  const missingVoicesFor = (doc: VoiceDocument) => {
    const missing: Array<{ scope: 'document' | 'sentence'; sentenceId?: string; voiceId: string }> =
      [];
    if (!vw.library?.has) return missing;
    if (doc.voice && !vw.library.has(doc.voice, { mode: 'human' })) {
      missing.push({ scope: 'document', voiceId: doc.voice });
    }
    for (const s of doc.sentences) {
      if (s.voice && !vw.library.has(s.voice, { mode: 'human' })) {
        missing.push({ scope: 'sentence', sentenceId: s.id, voiceId: s.voice });
      }
    }
    return missing;
  };
  const recordVoiceWholeProduct = (
    space: VoiceSpace,
    rel: string,
    doc: VoiceDocument,
    whole: PreparedAudio,
    savedText: string,
  ) => {
    if (!space.store) return;
    const relKey = assetKey(rel);
    const sourceNodeId = vw.workspace
      .canvasOf(space.dir)
      .canvas.nodes.find((n) => assetKey(n.asset || '') === relKey)?.id;
    const fileRel = path.posix.join(path.posix.dirname(rel), whole.audio.file);
    const productInput = {
      pack: 'voice',
      kind: 'voice',
      file: fileRel,
      name: doc.title || path.posix.basename(rel, '.voice.json'),
      productFileHash: whole.audio.sha256,
      ...(sourceNodeId ? { sourceNodeId } : {}),
      sourceAsset: rel,
      sourceDocHash: createHash('sha256').update(savedText).digest('hex'),
      specKey: `wav@${whole.audio.sampleRate}hz`,
      specLabel: `WAV ${whole.audio.sampleRate}Hz`,
      duration: whole.audio.duration,
      registerOnCanvas: false,
    };
    if (vw.workspace.recordProduct) {
      vw.workspace.recordProduct(space.dir, productInput);
    } else {
      space.store.update(
        'products',
        (data) => {
          const list = (data.products ||= []) as Array<Record<string, unknown>>;
          list.push({ id: `voice_${randomUUID()}`, at: Date.now(), ...productInput });
        },
        { actor: 'human', op: 'voice' },
      );
    }
  };
  type Recovery = Pick<VoiceJob, 'undo'>;
  const changes = new WeakMap<Recovery, VoiceRevisionFile[]>();
  const finishUndo = (space: VoiceSpace, recovery: Recovery) => {
    const files = changes.get(recovery);
    if (files?.length) {
      recovery.undo[0] = saveVoiceRevision(
        workspaceStorage(vw.workspace).resolveStateDir(space.dir),
        files,
      );
      changes.delete(recovery);
    }
  };
  function finishWholeProduct(
    space: VoiceSpace,
    recovery: Recovery,
    rel: string,
    doc: VoiceDocument,
    whole: PreparedAudio,
    savedText: string,
  ) {
    finishUndo(space, recovery);
    try {
      recordVoiceWholeProduct(space, rel, doc, whole, savedText);
    } catch (error) {
      console.warn('配音已保存，产物台账登记失败：' + errorMessage(error));
    }
  }
  const assertRevision = (item: LoadedVoice, revision: unknown) => {
    if (typeof revision !== 'string' || item.revision !== revision)
      fail(409, '声音文件已变化，请重新读取 revision');
  };
  const checkForeignLock = (space: VoiceSpace, rel: string, holder?: VoiceLeaseHolder) => {
    const relKey = assetKey(rel);
    const ids = vw.workspace
      .canvasOf(space.dir)
      .canvas.nodes.filter((n) => assetKey(n.asset || '') === relKey)
      .map((n) => n.id);
    if (!ids.length) return;
    const hits: VoiceLockHit[] = vw.leases?.lockedBy
      ? vw.leases.lockedBy(space.dir, ids, holder?.workerId)
      : vw.groups?.lockedBy?.(space.dir, ids) || [];
    const filtered = holder?.workerId
      ? hits.filter((x) => (x.holder?.workerId || x.group?.id) !== holder.workerId)
      : hits;
    if (filtered.length) {
      const first = filtered[0];
      const conflictHolder = first.holder || {
        workerId: first.lease?.holder?.workerId || first.group?.id || 'locked',
        kind: 'dispatch-group',
        label: first.group?.label || '已锁定',
        ...(first.group?.id ? { groupId: first.group.id } : {}),
      };
      const hitNodes = [...new Set(filtered.flatMap((x) => x.nodes || ids))];
      throw Object.assign(new Error('声音节点正在被其它任务使用'), {
        status: 423,
        code: 'LEASE_CONFLICT',
        holder: conflictHolder,
        nodeIds: hitNodes,
        preemptable: first.lease?.preemptable ?? true,
      });
    }
  };
  const assertWritable = (space: VoiceSpace, rel: string, holder?: VoiceLeaseHolder) => {
    const relKey = assetKey(rel);
    const ids = vw.workspace
      .canvasOf(space.dir)
      .canvas.nodes.filter((n) => assetKey(n.asset || '') === relKey)
      .map((n) => n.id);
    if (!ids.length) return;
    if (holder && vw.leases?.acquireOrAssert) {
      vw.leases.acquireOrAssert(space.dir, ids, holder);
      return;
    }
    checkForeignLock(space, rel, holder);
  };
  const recognition = async (dir: string) =>
    vw.media.recognition
      ? vw.media.recognition(dir)
      : { available: false, reason: '没有配置识别服务' };
  const audioURL = (dir: string, rel: string, sha256: string, sentence?: string) =>
    '/vw-api/p/voice/audio?' +
    new URLSearchParams({
      dir,
      path: rel,
      ...(sentence ? { sentence } : {}),
      v: sha256.slice(0, 12),
    });
  async function read(space: VoiceSpace, file: unknown) {
    const r = loaded(space, file),
      recognized = await recognition(space.dir);
    const aligned = timing(r.doc);
    const sentences = aligned.sentences.map((s) => {
      const result = {
        ...s,
        ...(s.audio ? { audioUrl: audioURL(space.dir, r.rel, s.audio.sha256, s.id) } : {}),
      };
      if (!recognized.available) {
        delete result.recognized;
        delete result.diff;
      }
      return result;
    });
    const missingVoices = missingVoicesFor(r.doc);
    return {
      ...r.doc,
      sentences,
      revision: r.revision,
      duration: aligned.duration,
      recognition: recognized,
      missingVoices,
      ...(r.doc.audio ? { audioUrl: audioURL(space.dir, r.rel, r.doc.audio.sha256) } : {}),
      mismatches: sentences.filter((s) => s.diff?.some((d) => d.op !== 'equal')).map((s) => s.id),
    };
  }
  async function create(
    space: VoiceSpace,
    body: Record<string, unknown>,
    { actor = 'human' }: { actor?: string } = {},
  ) {
    const rel = checkNodePath(space, body?.path, false);
    if (space.fs.exists(rel)) fail(409, `声音文件已存在：${rel}`);
    const stem = path.posix.basename(rel, '.voice.json') || '配音';
    const rawSentences = body?.sentences === undefined ? [] : body.sentences;
    if (!Array.isArray(rawSentences)) fail(400, 'sentences 必须是数组');
    const doc = validateVoice({
      version: 1,
      title: typeof body?.title === 'string' && body.title.trim() ? body.title.trim() : stem,
      voice: body?.voice === undefined ? null : body.voice,
      sentences: rawSentences.map((rawItem: unknown, idx: number) => {
        if (!rawItem || typeof rawItem !== 'object' || Array.isArray(rawItem))
          fail(400, '句子项必须是对象');
        const s = rawItem as Record<string, unknown>;
        return {
          id: typeof s.id === 'string' && s.id.trim() ? s.id.trim() : `s_${idx + 1}`,
          text: String(s.text ?? ''),
          ...(s.voice !== undefined ? { voice: s.voice } : {}),
          ...(s.gapAfter !== undefined ? { gapAfter: s.gapAfter } : {}),
          state: 'empty' as const,
        };
      }),
      updatedAt: new Date().toISOString(),
    });
    space.fs.createFile(rel, JSON.stringify(doc, null, 2) + '\n', { actor });
    workspaceStorage(vw.workspace).refreshWorkspaceAnchors(space.dir);
    let nodeId: string | undefined;
    if (body?.addNode && vw.workspace?.updateCanvas) {
      const updated = await vw.workspace.updateCanvas(
        space.dir,
        {
          addNodes: [
            {
              asset: rel,
              label: doc.title,
              ...(typeof body.x === 'number' ? { x: body.x } : {}),
              ...(typeof body.y === 'number' ? { y: body.y } : {}),
            },
          ],
        },
        { actor },
      );
      const relKey = assetKey(rel);
      const updatedNodes =
        updated && typeof updated === 'object'
          ? (updated as { canvas?: { nodes?: Array<{ id: string; asset?: string }> } }).canvas
              ?.nodes
          : undefined;
      nodeId = updatedNodes?.find((n) => assetKey(n.asset || '') === relKey)?.id;
    }
    vw.emit('changed', { dir: space.dir, path: rel });
    vw.workspace?.changed?.(space.dir, [rel], 'voice-create');
    return { ...(await read(space, rel)), path: rel, ...(nodeId ? { nodeId } : {}) };
  }
  function save(
    space: VoiceSpace,
    rel: string,
    doc: VoiceDocument,
    revision: string,
    actor: string,
    holder: VoiceLeaseHolder | undefined,
    reacquire: boolean,
    recovery: Pick<VoiceJob, 'undo'>,
    syncAudio = false,
    prepared?: PreparedAudio,
  ) {
    if (reacquire) assertWritable(space, rel, holder);
    else checkForeignLock(space, rel, holder);
    safe(space.fs.abs(rel));
    validateVoice(doc);
    const storage = workspaceStorage(vw.workspace);
    const state = storage.resolveStateDir(space.dir);
    const text = JSON.stringify(doc, null, 2) + '\n';
    return storage.withVoicePublication(space.dir, state, () => {
      // Validate the retained space under the lease before preparing any writes.
      const before = space.fs.readText(rel);
      if (before.hash !== revision) fail(409, '声音文件已变化，请重新读取 revision');
      const files = changes.get(recovery) ?? [];
      const original = files[0]?.text ?? before.text;
      let created: string | undefined;
      try {
        if (prepared) {
          const { abs, target } = mediaPath(space, rel, prepared.audio);
          if (space.fs.exists(target)) {
            if (
              fs.statSync(abs).size !== prepared.data.length ||
              hash(fs.readFileSync(abs)) !== prepared.audio.sha256
            )
              fail(409, '已有音频版本内容不匹配');
          } else {
            space.fs.createBinary(target, prepared.data, { actor });
            created = abs;
          }
        }
        if (syncAudio && doc.audio) {
          const linked = planVoiceAudioInCompositions(
            space.dir,
            rel,
            path.posix.join(path.posix.dirname(rel), doc.audio.file),
            timing(doc).duration || doc.audio.duration,
            (file, action) => {
              if (action === 'write') checkForeignLock(space, file, holder);
            },
            vw.workspace,
          );
          const committed = commitVoiceRevision(
            space.dir,
            state,
            [{ path: rel, text, expected: revision }, ...linked],
            'edit',
          );
          files.push(...committed.inverse.slice(1));
          if (linked.length)
            vw.workspace.changed?.(
              space.dir,
              linked.map((f) => f.path),
              'voice-sync',
            );
        } else {
          const result = space.fs.writeText(rel, text, { base: { hash: revision }, actor });
          if (!result.hash) fail(409, '声音文件已变化，请重新读取 revision');
        }
      } catch (error) {
        if (created && prepared && !storage.hasPendingVoiceRevision(state)) {
          const current = loaded(space, rel).doc;
          const referenced = [current.audio, ...current.sentences.map((s) => s.audio)].some(
            (audio) => audio?.file === prepared.audio.file,
          );
          if (!referenced) fs.unlinkSync(created);
        }
        if (syncAudio) changes.delete(recovery);
        throw error;
      }
      const revisionAfter = voiceHash(text);
      const linked = files.filter((file) => file.path !== rel);
      changes.set(recovery, [{ path: rel, text: original, expected: revisionAfter }, ...linked]);
      workspaceStorage(vw.workspace).refreshWorkspaceAnchors(space.dir);
      return { revision: revisionAfter, text };
    });
  }
  async function concatSentenceAudio(
    space: VoiceSpace,
    rel: string,
    doc: VoiceDocument,
    signal?: AbortSignal,
  ): Promise<PreparedAudio> {
    const buffers: Buffer[] = [];
    let bytes = 0;
    for (const sentence of doc.sentences) {
      if (!sentence.audio) fail(409, '句子尚无音频');
      const pcm = await decode(await readAudio(audioFile(space, rel, sentence.audio)), signal);
      const gap = Buffer.alloc(Math.round((sentence.gapAfter || 0) * RATE) * 2);
      bytes += pcm.length + gap.length;
      if (bytes > 128 * 1024 * 1024 - 44) fail(413, '整段音频超过 128 MiB');
      buffers.push(pcm, gap);
    }
    return prepareAudio(rel, Buffer.concat(buffers), 'all');
  }
  async function update(
    space: VoiceSpace,
    body: Record<string, unknown>,
    { actor = 'human', holder }: { actor?: string; holder?: VoiceLeaseHolder } = {},
  ) {
    const r = loaded(space, body.path);
    assertWritable(space, r.rel, holder);
    if (active.has(activeKey(space.dir, r.rel)))
      fail(409, '正在生成，请先取消任务', 'VOICE_GENERATING');
    assertRevision(r, body.revision);
    let base = r.doc;
    const restores = body.restoreSentences ?? [];
    if (!Array.isArray(restores) || restores.length > 500) fail(400, '删句回执无效');
    for (const restore of restores) {
      if (!restore || typeof restore.id !== 'string') fail(400, '缺少恢复句子 ID');
      const state = workspaceStorage(vw.workspace).resolveStateDir(space.dir);
      const { files, direction } = readVoiceReceipt(state, restore.receipt);
      if (direction !== 'undo' || files[0].path !== r.rel) fail(409, '删句回执与声音文件不符');
      const previous = validateVoice(JSON.parse(files[0].text));
      const restored = previous.sentences.find((s) => s.id === restore.id);
      if (!restored || base.sentences.some((s) => s.id === restore.id)) fail(409, '删句回执已失效');
      if (!restored.voice && previous.voice !== base.voice && restored.audio)
        restored.state = 'stale';
      base = { ...base, audio: undefined, sentences: [...base.sentences, restored] };
    }
    const doc = editVoice(base, body.patch);
    const recovery: Pick<VoiceJob, 'undo'> = { undo: [] };
    let prepared: PreparedAudio | undefined;
    if (
      doc.sentences.length > 0 &&
      !doc.audio &&
      doc.sentences.every((s) => s.state === 'ready' && s.audio)
    ) {
      prepared = await concatSentenceAudio(space, r.rel, doc);
      doc.audio = prepared.audio;
    }
    const saved = save(
      space,
      r.rel,
      doc,
      r.revision,
      actor,
      holder,
      true,
      recovery,
      !!doc.audio?.file && doc.audio.file !== r.doc.audio?.file,
      prepared,
    );
    if (prepared) finishWholeProduct(space, recovery, r.rel, doc, prepared, saved.text);
    else finishUndo(space, recovery);
    vw.emit('changed', { dir: space.dir, path: r.rel });
    vw.workspace?.changed?.(space.dir, [r.rel], 'voice-update');
    return { ...(await read(space, r.rel)), undo: recovery.undo };
  }
  function audio(space: VoiceSpace, file: unknown, sentence?: unknown) {
    const sentenceId = typeof sentence === 'string' && sentence ? sentence : undefined;
    const r = loaded(space, file),
      row = sentenceId ? r.doc.sentences.find((s) => s.id === sentenceId)?.audio : r.doc.audio;
    if (!row) fail(404, '尚无该音频');
    return audioFile(space, r.rel, row);
  }
  function audioFile(space: VoiceSpace, rel: string, row: VoiceAudio) {
    const { abs, target } = mediaPath(space, rel, row);
    if (!space.fs.exists(target)) fail(404, '尚无该音频');
    const stat = fs.statSync(abs, { bigint: true, throwIfNoEntry: false });
    if (!stat) fail(404, '尚无该音频');
    const size = Number(stat.size);
    if (size > 128 * 1024 * 1024) fail(413, '音频过大');
    if (size < 44) fail(400, '声音节点音频必须是有效 WAV');
    const etag = `W/"${row.sha256}-${size}-${stat.mtimeMs}-${stat.ctimeNs}"`;
    return {
      abs,
      row,
      size,
      etag,
      stream(start = 0, end = size - 1) {
        const { fd } = openVerifiedFile(abs, stat);
        try {
          const header = Buffer.alloc(12);
          if (
            fs.readSync(fd, header, 0, 12, 0) !== 12 ||
            header.toString('ascii', 0, 4) !== 'RIFF' ||
            header.toString('ascii', 8, 12) !== 'WAVE' ||
            header.readUInt32LE(4) !== size - 8
          )
            fail(400, '声音节点音频必须是有效 WAV');
          return fs.createReadStream(abs, { fd, start, end });
        } catch (error) {
          fs.closeSync(fd);
          throw error;
        }
      },
    };
  }
  async function readAudio(file: ReturnType<typeof audioFile>) {
    const data = await buffer(file.stream());
    if (hash(data) !== file.row.sha256) fail(409, '音频摘要不符');
    return data;
  }
  async function waveform(
    space: VoiceSpace,
    file: unknown,
    sentence?: unknown,
    rawPoints?: unknown,
  ) {
    const points = rawPoints === undefined || rawPoints === '' ? 1200 : Number(rawPoints);
    if (!Number.isInteger(points) || points < 1) fail(400, 'points 必须是正整数');
    const r = loaded(space, file);
    const sentenceId = typeof sentence === 'string' && sentence ? sentence : undefined;
    const targetSentence = sentenceId
      ? r.doc.sentences.find((s) => s.id === sentenceId)
      : undefined;
    if (sentenceId && !targetSentence) fail(404, '尚无该音频');
    const metaRow = sentenceId ? targetSentence?.audio : r.doc.audio;
    if (!metaRow) return { duration: 0, peaks: [] };
    const count = Math.min(4000, points),
      result = audioFile(space, r.rel, metaRow),
      key = JSON.stringify([result.abs, result.etag, count]);
    let cachedPeaks = cache.get(key);
    if (!cachedPeaks) {
      const pcm = await decode(await readAudio(result));
      cachedPeaks = peaks(pcm, count);
      cache.set(key, cachedPeaks);
      if (cache.size > 64) {
        const oldest = cache.keys().next().value;
        if (oldest !== undefined) cache.delete(oldest);
      }
    }
    return { duration: metaRow.duration, peaks: cachedPeaks };
  }
  function prepareAudio(rel: string, pcm: Buffer, label: string): PreparedAudio {
    const parent = directory(rel);
    const data = wav(pcm),
      sha256 = hash(data),
      file = `${parent}/${label}-${sha256}.wav`;
    return {
      data,
      audio: {
        file: path.posix.relative(path.posix.dirname(rel), file),
        duration: pcm.length / (RATE * 2),
        sampleRate: RATE,
        sha256,
      },
    };
  }
  const publicJob = (job: VoiceJob) => {
    const { controller: _controller, work: _work, ...out } = job;
    return out;
  };
  function claimVoice(space: VoiceSpace, first: LoadedVoice, controller: AbortController) {
    const dir = path.join(
      workspaceStorage(vw.workspace).resolveStateDir(space.dir),
      'voice-claims',
    );
    safe(dir, true);
    fs.mkdirSync(dir, { recursive: true });
    pruneVoiceStaging(dir);
    const key =
      process.platform === 'darwin'
        ? first.rel.normalize('NFC').toLowerCase()
        : assetKey(first.rel);
    const file = path.join(dir, hash(Buffer.from(key)) + '.json');
    safe(file);
    pendingReleases.get(file)?.();
    const release = acquireFileLock(file, () =>
      Object.assign(new Error('该声音节点正在生成'), { status: 409, code: 'VOICE_GENERATING' }),
    );
    const unlock = () => releaseVoiceClaim(file, release, releaseRetryDelaysMs);
    try {
      assertRevision(loaded(space, first.rel), first.revision);
      const owner = JSON.parse(fs.readFileSync(file, 'utf8'));
      const beat = () =>
        atomicWrite(
          file,
          JSON.stringify({ ...owner, revision: first.revision, heartbeat: Date.now() }),
          release.assertOwned,
        );
      beat();
      const timer = setInterval(() => {
        try {
          beat();
        } catch (error) {
          controller.abort(error);
        }
      }, 15_000).unref();
      return {
        staging: path.join(dir, owner.token + '.wav'),
        release() {
          clearInterval(timer);
          unlock();
        },
      };
    } catch (error) {
      unlock();
      throw error;
    }
  }
  function generate(
    space: VoiceSpace,
    body: Record<string, unknown>,
    { actor = 'agent', holder }: { actor?: string; holder?: VoiceLeaseHolder } = {},
  ) {
    const first = loaded(space, body.path);
    const rawIds = body.ids === undefined ? first.doc.sentences.map((s) => s.id) : body.ids;
    if (
      !Array.isArray(rawIds) ||
      !rawIds.length ||
      rawIds.some((id): id is string => typeof id !== 'string') ||
      new Set(rawIds).size !== rawIds.length ||
      rawIds.some((id) => !first.doc.sentences.some((s) => s.id === id))
    )
      fail(400, 'ids 必须是存在且不重复的句子 ID');
    const ids = rawIds as string[];
    assertWritable(space, first.rel, holder);
    const key = activeKey(space.dir, first.rel);
    if (active.has(key)) fail(409, '该声音节点正在生成', 'VOICE_GENERATING');
    assertRevision(first, body.revision);
    const synthesize = vw.media.synthesize;
    if (!synthesize) fail(503, '声音生成服务尚未加载');

    const isPlain = (v: unknown): v is Record<string, unknown> =>
      Boolean(v && typeof v === 'object' && !Array.isArray(v));
    if (
      body.speed !== undefined &&
      (typeof body.speed !== 'number' || !Number.isFinite(body.speed) || body.speed <= 0)
    )
      fail(400, 'speed 必须是大于 0 的数字');
    if (
      body.format !== undefined &&
      (typeof body.format !== 'string' || !body.format.trim() || body.format.trim().length > 24)
    )
      fail(400, 'format 必须是非空音频格式字符串');
    if (body.seed !== undefined && (typeof body.seed !== 'number' || !Number.isInteger(body.seed)))
      fail(400, 'seed 必须是整数');
    if (body.model !== undefined && typeof body.model !== 'string') fail(400, 'model 必须是字符串');
    if (body.providerOptions !== undefined && !isPlain(body.providerOptions))
      fail(400, 'providerOptions 必须是对象');
    if (body.options !== undefined && !isPlain(body.options)) fail(400, 'options 必须是对象');
    if (body.strictParameters !== undefined && typeof body.strictParameters !== 'boolean')
      fail(400, 'strictParameters 必须是布尔值');

    const synthParams = {
      ...(body.speed !== undefined ? { speed: body.speed as number } : {}),
      ...(body.format !== undefined ? { format: String(body.format).trim() } : {}),
      ...(body.seed !== undefined ? { seed: body.seed as number } : {}),
      ...(typeof body.model === 'string' && body.model.trim() ? { model: body.model.trim() } : {}),
      ...(isPlain(body.providerOptions)
        ? { providerOptions: body.providerOptions as Record<string, Record<string, unknown>> }
        : {}),
      ...(isPlain(body.options) ? { options: body.options } : {}),
      ...(body.strictParameters !== undefined
        ? { strictParameters: body.strictParameters as boolean }
        : {}),
    };

    const job: VoiceJob = {
      id: randomUUID(),
      dir: space.dir,
      path: first.rel,
      status: 'running',
      completed: 0,
      total: ids.length,
      failed: [] as string[],
      warnings: [] as ProviderWarning[],
      error: undefined as string | undefined,
      undo: [],
      controller: new AbortController(),
      work: null as Promise<void> | null,
    };
    const claim = claimVoice(space, first, job.controller);
    jobs.set(job.id, job);
    active.set(key, job.id);
    if (jobs.size > 100)
      for (const [id, old] of jobs) {
        if (!['running', 'canceling'].includes(old.status)) {
          jobs.delete(id);
          break;
        }
      }
    const emit = () => vw.emit('progress', publicJob(job));
    job.work = (async () => {
      let revision = first.revision;
      const signal = job.controller.signal;
      try {
        const recognitionState = await recognition(space.dir);
        for (const id of ids) {
          signal.throwIfAborted();
          const r = loaded(space, first.rel);
          assertRevision(r, revision);
          const sentence = r.doc.sentences.find((s) => s.id === id);
          if (!sentence) fail(404, `句子不存在：${id}`);
          const previous = sentence.audio;
          let prepared: PreparedAudio | undefined;
          try {
            if (!sentence.text.trim()) fail(400, '句子文稿为空');
            const result = await synthesize({
              dir: space.dir,
              text: sentence.text,
              voice: sentence.voice || r.doc.voice,
              ...synthParams,
              signal,
              requestId: `${job.id}:${id}`,
            });
            if (Array.isArray(result.warnings) && result.warnings.length) {
              const seen = new Set((job.warnings || []).map((w) => JSON.stringify(w)));
              for (const w of result.warnings) {
                const sig = JSON.stringify(w);
                if (!seen.has(sig)) {
                  seen.add(sig);
                  (job.warnings ||= []).push(w);
                }
              }
            }
            const pcm = await decode(Buffer.from(result.data), signal);
            signal.throwIfAborted();
            assertRevision(loaded(space, first.rel), revision);
            checkForeignLock(space, first.rel, holder);
            prepared = prepareAudio(first.rel, pcm, id);
            sentence.audio = prepared.audio;
            delete sentence.words;
            delete sentence.recognized;
            delete sentence.diff;
            delete sentence.error;
            if (result.words) sentence.words = result.words;
            if (recognitionState.available && vw.media.recognize) {
              try {
                fs.writeFileSync(claim.staging, prepared.data, { flag: 'wx' });
                const hit = await vw.media.recognize({
                  dir: space.dir,
                  data: prepared.data,
                  file: claim.staging,
                  signal,
                  requestId: `${job.id}:${id}:asr`,
                });
                if (hit) {
                  sentence.recognized = hit.text;
                  sentence.diff = compareSpeech(sentence.text, hit.text);
                  if (!sentence.words && hit.words) sentence.words = hit.words;
                }
              } catch (e) {
                signal.throwIfAborted();
                (job.warnings ||= []).push({
                  code: 'unsupported',
                  field: 'recognition',
                  detail: `句子 ${id} 已保留音频，识别失败：${errorMessage(e).slice(0, 500)}`,
                });
              } finally {
                fs.rmSync(claim.staging, { force: true });
              }
            }
            sentence.state = 'ready';
            validateVoice(r.doc);
          } catch (e: unknown) {
            signal.throwIfAborted();
            assertRevision(loaded(space, first.rel), revision);
            sentence.audio = previous;
            sentence.state = 'failed';
            sentence.error = errorMessage(e).slice(0, 2000);
            delete sentence.words;
            delete sentence.recognized;
            delete sentence.diff;
            job.failed.push(id);
            prepared = undefined;
          }
          signal.throwIfAborted();
          r.doc.updatedAt = new Date().toISOString();
          delete r.doc.audio;
          revision = save(
            space,
            first.rel,
            r.doc,
            revision,
            actor,
            holder,
            false,
            job,
            false,
            prepared,
          ).revision;
          job.completed++;
          emit();
        }
        signal.throwIfAborted();
        const final = loaded(space, first.rel);
        assertRevision(final, revision);
        if (
          final.doc.sentences.length > 0 &&
          final.doc.sentences.every((s) => s.state === 'ready' && s.audio)
        ) {
          const whole = await concatSentenceAudio(space, first.rel, final.doc, signal);
          signal.throwIfAborted();
          assertRevision(loaded(space, first.rel), revision);
          final.doc.audio = whole.audio;
          const saved = save(
            space,
            first.rel,
            final.doc,
            revision,
            actor,
            holder,
            false,
            job,
            true,
            whole,
          );
          finishWholeProduct(space, job, first.rel, final.doc, whole, saved.text);
        }
        job.status = job.failed.length ? 'partial' : 'done';
      } catch (e: unknown) {
        job.status = signal.aborted ? 'canceled' : 'failed';
        job.error = signal.aborted ? '已取消；完成的句子已保留' : errorMessage(e).slice(0, 2000);
      } finally {
        try {
          finishUndo(space, job);
        } catch (error) {
          job.status = 'failed';
          job.error = '配音撤销回执写入失败：' + errorMessage(error);
        }
        try {
          claim.release();
        } catch (error) {
          console.warn('配音生成锁释放失败：' + errorMessage(error));
        }
        active.delete(key);
        emit();
        vw.emit('changed', { dir: space.dir, path: first.rel });
        vw.workspace?.changed?.(space.dir, [first.rel], 'voice-generate');
      }
    })().catch((error: unknown) => {
      console.warn('配音后台任务收尾失败：' + errorMessage(error));
    });
    emit();
    return publicJob(job);
  }
  function issues(dir: string) {
    if (!vw.library?.has) return [];
    const out: Array<{ id: string; node: string; title: string; reason: string; at: number }> = [];
    try {
      const space = vw.workspace.open(dir);
      const { canvas } = vw.workspace.canvasOf(dir);
      for (const n of canvas?.nodes || []) {
        if (typeof n?.asset !== 'string' || !n.asset.endsWith('.voice.json')) continue;
        try {
          const r = loaded(space, n.asset);
          const missing = missingVoicesFor(r.doc);
          if (!missing.length) continue;
          const missingIds = [...new Set(missing.map((m) => m.voiceId))];
          out.push({
            id: `voice-missing:${n.id}`,
            node: n.id,
            title: `配音「${n.label || r.doc.title || n.asset}」引用的音色已缺失`,
            reason: `音色库中找不到 ${missingIds.join('、')}，请重新选择音色；已合成的音频已保留。`,
            at: 0,
          });
        } catch {
          /* skip unreadable or missing file (handled by broken-link check) */
        }
      }
    } catch {
      /* ignore */
    }
    return out;
  }
  const get = (dir: string, id: string) => {
    const job = jobs.get(id);
    if (!job || !sameDir(job.dir, dir)) fail(404, '任务不存在');
    return job;
  };
  const source = {
    types: ['voice'],
    async describe(dir: string, node: { asset: string }) {
      const r = loaded(vw.workspace.open(dir), node.asset),
        aligned = timing(r.doc);
      return {
        dur: aligned.duration,
        audio: true,
        video: false,
        segments: aligned.sentences.map((s) => ({
          id: s.id,
          label: s.text,
          start: s.start,
          dur: s.end - s.start,
        })),
      };
    },
    async signature(dir: string, node: { asset: string }) {
      const r = loaded(vw.workspace.open(dir), node.asset);
      return r.revision + ':' + (r.doc.audio?.sha256 || '');
    },
    async media(dir: string, node: { asset: string }) {
      try {
        const space = vw.workspace.open(dir),
          r = loaded(space, node.asset);
        if (!r.doc.sentences.length || r.doc.sentences.some((s) => s.state !== 'ready'))
          fail(409, '声音含尚未生成、过期或失败的句子');
        const result = audio(space, node.asset);
        const digest = createHash('sha256');
        for await (const chunk of result.stream()) digest.update(chunk);
        const row = result.row;
        if (digest.digest('hex') !== row.sha256) fail(409, '音频摘要不符');
        return { status: 'ready', file: result.abs, kind: 'wav', hash: row.sha256 };
      } catch (e: unknown) {
        return { status: 'error', error: errorMessage(e) };
      }
    },
  };
  return {
    read,
    create,
    update,
    generate,
    waveform,
    audio,
    source,
    issues,
    job: (dir: string, id: string) => publicJob(get(dir, id)),
    cancel(dir: string, id: string) {
      const job = get(dir, id);
      if (job.status === 'running') {
        job.status = 'canceling';
        job.controller.abort();
      }
      return publicJob(job);
    },
    wait: (dir: string, id: string) => get(dir, id).work,
    dispose() {
      for (const job of jobs.values()) if (job.status === 'running') job.controller.abort();
    },
  };
}
