import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Readable } from 'node:stream';
import type { ReadableStream as NodeWebReadableStream } from 'node:stream/web';
import { pipeline } from 'node:stream/promises';
import {
  normalizeProviderJobState,
  type ProviderRuntime,
  type ProviderRuntimeArtifact,
  type ProviderRuntimeAssetInput,
} from '../../../../src/shared/provider-runtime.ts';
import {
  DEFAULT_DIR,
  EXT_MIME,
  FILE,
  KIND_EXT,
  MIME_EXT,
  PREFIXED,
  SEP,
  TERMINAL_STATES,
  err,
  errorMessage,
  hex,
  safeRel as safeProjectPath,
  sniffTextExt,
  uniquePath,
  type ArtifactSource,
  type GenerationCore,
  type GenerationData,
  type GenerationJob,
  type SavedArtifact,
  type ToolExecContext,
} from './types.ts';

export interface GenerationStoreDeps {
  core: GenerationCore;
  providers: ProviderRuntime;
  sessionCwd: (exec: ToolExecContext | undefined) => Promise<string>;
  log: (message: string) => void;
}

// Machine-level state fallback (never writes `.meridian/` or `.vw/` inside user project directories).
function defaultStateDirFor(dir: string): string {
  const base =
    process.env.MERIDIAN_STATE_DIR?.trim() ||
    path.join(os.tmpdir(), 'meridian-video-node-state');
  const resolved = path.resolve(dir);
  const norm = process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  const key = crypto.createHash('sha256').update(norm).digest('hex').slice(0, 16);
  return path.join(base, key);
}

function defaultLookupStateDir(dir: string): string | null {
  const target = defaultStateDirFor(dir);
  return fs.existsSync(target) ? target : null;
}

function defaultResolveStateDir(dir: string): string {
  const target = defaultStateDirFor(dir);
  fs.mkdirSync(target, { recursive: true });
  return target;
}

function safePath(file: string, directory = false): boolean {
  let exists = false;
  for (let at = path.resolve(file); ; at = path.dirname(at)) {
    const stat = fs.lstatSync(at, { throwIfNoEntry: false });
    if (stat) {
      if (
        stat.isSymbolicLink() ||
        (stat.isFile() && stat.nlink !== 1) ||
        (!stat.isFile() && !stat.isDirectory())
      ) {
        throw err(403, '安全路径校验失败：不允许符号链接或特殊文件');
      }
      if (at === path.resolve(file)) {
        exists = directory ? stat.isDirectory() : stat.isFile();
      }
    }
    const parent = path.dirname(at);
    if (parent === at) break;
  }
  return exists;
}

function atomicWrite(file: string, content: Buffer | string): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const tmp = path.join(path.dirname(file), `.tmp-${crypto.randomUUID()}`);
  try {
    fs.writeFileSync(tmp, content, { flag: 'wx' });
    fs.renameSync(tmp, file);
  } catch (e) {
    fs.rmSync(tmp, { force: true });
    throw e;
  }
}

function acquireFileLock(file: string, onBusy: () => Error): () => void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const token = crypto.randomUUID();
  const payload = JSON.stringify({ pid: process.pid, token, at: Date.now() });
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const fd = fs.openSync(file, fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_WRONLY);
      try {
        fs.writeSync(fd, payload);
      } finally {
        fs.closeSync(fd);
      }
      return () => {
        try {
          const cur = JSON.parse(fs.readFileSync(file, 'utf8')) as { token?: string };
          if (cur.token === token) fs.rmSync(file, { force: true });
        } catch {
          /* ignore */
        }
      };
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
        if (readErr === error || (readErr as { status?: number })?.status === 409) throw readErr;
      }
      throw onBusy();
    }
  }
  throw onBusy();
}

// Separate store instances in one event loop must yield while an async slot owner runs.
const slotQueue = new Map<string, Promise<unknown>>();

export function createGenerationStore({ core, providers, sessionCwd, log }: GenerationStoreDeps) {
  const lookup = core.lookupStateDir ?? defaultLookupStateDir;
  const resolve = core.resolveStateDir ?? defaultResolveStateDir;
  const safeRel = (dir: string, rel: string) => safeProjectPath(dir, rel, lookup);
  async function dirOf(
    args: Record<string, unknown>,
    exec: ToolExecContext | undefined,
  ): Promise<string> {
    const d = (typeof args.workspace === 'string' && args.workspace) || (await sessionCwd(exec));
    const dir = core.spaceOf(d || undefined).dir;
    lookup(dir); // Also checks machine/project separation before accessing any project asset.
    return dir;
  }

  const genData = (dir: string): GenerationData => core.spaceOf(dir).store.read('gen').data;

  const record = (dir: string, fn: (data: GenerationData) => unknown) =>
    core.spaceOf(dir).store.update(
      'gen',
      (data) => {
        data.jobs ||= [];
        data.assets ||= [];
        return fn(data);
      },
      { actor: 'agent', journal: false },
    );

  function reserve(dir: string, job: GenerationJob): GenerationJob | undefined {
    let existing: GenerationJob | undefined;
    record(dir, (data) => {
      existing = job.request_id
        ? (data.jobs!.find((row) => row.tool === job.tool && row.request_id === job.request_id) ??
          data.jobs!.find((row) => row.request_id === job.request_id))
        : undefined;
      if (!existing) data.jobs!.push(job);
    });
    return existing;
  }

  function resolveAssetInput(
    dir: string,
    id: string,
    role?: ProviderRuntimeAssetInput['role'],
  ): ProviderRuntimeAssetInput {
    const m = PREFIXED.exec(String(id || ''));
    if (!m) throw err(400, `素材 id 不对（用 import_media 返回的 asset_id）：${id}`);
    if (m[1] !== FILE) {
      return { id, role, kind: role === 'audio' ? 'audio' : 'image' };
    }
    const a = (genData(dir).assets || []).find((x) => x.id === id);
    if (!a) throw err(404, `这个工作区没有登记这个素材：${id}（先 import_media）`);
    const abs = safeRel(dir, a.path);
    if (!fs.existsSync(abs)) throw err(404, `素材文件已不在：${a.path}`);
    const st = fs.statSync(abs);
    const mime = EXT_MIME[path.extname(abs).toLowerCase()] || 'application/octet-stream';
    const kind = (
      a.kind === 'video' || a.kind === 'audio' ? a.kind : 'image'
    ) as ProviderRuntimeAssetInput['kind'];
    return { id, role, kind, abs, rel: a.path, mime, size: st.size };
  }

  function persistSavedSlot(
    dir: string,
    jobId: string,
    aid: string,
    update: SavedArtifact | ((current: SavedArtifact) => SavedArtifact),
    source?: ArtifactSource,
  ) {
    let commit: SavedArtifact;
    record(dir, (g) => {
      const j = g.jobs!.find((x) => x.id === jobId);
      if (!j) throw err(404, '这个项目没有此生成任务');
      j.saved ||= {};
      commit = typeof update === 'function' ? update(j.saved[aid] ?? { phase: 'pending' }) : update;
      j.saved[aid] = commit;
      if (source) (j.artifacts ||= {})[aid] = source;
    });
    return commit!;
  }

  function stagingPath(state: string, jobId: string, aid: string): string {
    const name = crypto
      .createHash('sha256')
      .update(JSON.stringify([jobId, aid]))
      .digest('hex');
    return path.join(state, 'gen', '.staging', name + '.bin');
  }
  const stagedFile = (dir: string, jobId: string, aid: string) => {
    const state = lookup(dir);
    if (!state) return null;
    const file = stagingPath(state, jobId, aid);
    return safePath(file) ? file : null;
  };
  const hasStagedArtifact = (dir: string, jobId: string, aid: string) =>
    !!stagedFile(dir, jobId, aid);

  async function withSlot<T>(dir: string, jobId: string, aid: string, work: () => T | Promise<T>) {
    const file = stagingPath(resolve(dir), jobId, aid) + '.lock';
    const previous = slotQueue.get(file);
    const next = (async () => {
      await previous?.catch(() => {});
      safePath(file);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      const release = acquireFileLock(file, () => err(409, '其他生成任务正在保存此作品'));
      try {
        return await work();
      } finally {
        release();
      }
    })();
    slotQueue.set(file, next);
    try {
      return await next;
    } finally {
      if (slotQueue.get(file) === next) slotQueue.delete(file);
    }
  }

  async function validArtifact(file: string, expected?: string) {
    const stat = fs.statSync(file, { throwIfNoEntry: false });
    if (!stat?.isFile() || !stat.size) return false;
    if (!expected) return true;
    const hash = crypto.createHash('sha256');
    for await (const chunk of fs.createReadStream(file)) hash.update(chunk);
    return hash.digest('hex') === expected;
  }

  // The slot lock protects its intent. The workspace lock allocates a filename
  // shared by all slots, including other jobs with the same requested name.
  function publishArtifact(
    dir: string,
    jobId: string,
    aid: string,
    commit: SavedArtifact,
    temporary: string,
    destination: string,
    sha256: string,
  ): SavedArtifact {
    const release = acquireFileLock(path.join(resolve(dir), '.gen-publish.lock'), () =>
      err(409, '其他生成任务正在保存作品，请稍后重试'),
    );
    try {
      const abs = uniquePath(destination);
      const rel = path.relative(dir, abs).split(path.sep).join('/');
      persistSavedSlot(dir, jobId, aid, {
        ...commit,
        publication: {
          path: rel,
          temporary: path.relative(dir, temporary).split(path.sep).join('/'),
          sha256,
        },
      });
      fs.renameSync(temporary, abs);
      return {
        phase: 'downloaded',
        path: rel,
        sha256,
        requestedPath: commit.requestedPath,
        node: null,
        edgesLinked: false,
      };
    } finally {
      release();
    }
  }

  async function downloadArtifactFile(
    dir: string,
    providerId: string,
    art: ProviderRuntimeArtifact,
    job: GenerationJob,
    aid: string,
    commit: SavedArtifact,
    targetPath?: string,
  ): Promise<SavedArtifact> {
    let data = art.data ? Buffer.from(art.data) : null;
    let response: Response | undefined;
    let fetchedMime = art.mime;
    let fetchedExt = art.ext;
    const previous = targetPath && commit.path ? safeRel(dir, commit.path) : undefined;
    const localSource =
      previous && (await validArtifact(previous, commit.sha256)) ? previous : undefined;
    if (!data && !localSource) {
      const fetched = await providers.fetchArtifact({
        providerId,
        artifact: {
          remoteId: art.remoteId,
          url: art.url,
          mime: art.mime,
          ext: art.ext,
          kind: art.kind,
        },
        timeoutMs: 600000,
      });
      if (fetched.data) data = Buffer.from(fetched.data);
      response = fetched.response;
      if (fetched.mime) fetchedMime = fetched.mime;
      if (fetched.ext) fetchedExt = fetched.ext;
    }

    let urlExt = '';
    try {
      urlExt = art.url ? path.extname(new URL(art.url).pathname).toLowerCase() : '';
    } catch {
      /* 不是 URL */
    }
    const mime = String(fetchedMime || '')
      .split(';')[0]
      .trim()
      .toLowerCase();
    const needSniff = !fetchedExt && !MIME_EXT[mime] && (!mime || /octet-stream/i.test(mime));
    if (!data && needSniff && (art.kind === 'text' || !art.kind) && response?.body) {
      data = Buffer.from(await response.arrayBuffer());
      response = undefined;
    }
    const ext =
      fetchedExt ||
      MIME_EXT[mime] ||
      (EXT_MIME[urlExt] ? urlExt : '') ||
      (needSniff && data ? sniffTextExt(data) : '') ||
      KIND_EXT[art.kind] ||
      '.bin';
    const base = job.request_id
      ? String(job.request_id)
          .replace(/[^\w\u4e00-\u9fff.-]+/g, '-')
          .slice(0, 60)
      : art.remoteId || `gen-${Date.now()}`;
    const destination = targetPath
      ? safeRel(dir, targetPath)
      : commit.path && !fs.existsSync(safeRel(dir, commit.path))
        ? safeRel(dir, commit.path)
        : safeRel(dir, path.join(job.saveTo || DEFAULT_DIR, `${base}${ext}`));

    fs.mkdirSync(path.dirname(destination), { recursive: true });
    const tmp = path.join(path.dirname(destination), `.gen-${crypto.randomUUID()}.part`);
    const hash = crypto.createHash('sha256');
    let sha256: string;
    try {
      if (data) {
        hash.update(data);
        fs.writeFileSync(tmp, data, { flag: 'wx' });
      } else if (localSource || response?.body) {
        const stream = localSource
          ? fs.createReadStream(localSource)
          : Readable.fromWeb(response!.body as unknown as NodeWebReadableStream<Uint8Array>);
        stream.on('data', (chunk: Uint8Array) => {
          hash.update(chunk);
        });
        await pipeline(stream, fs.createWriteStream(tmp, { flags: 'wx' }));
      } else {
        throw err(502, '服务商没有给出作品内容');
      }
      if (!fs.statSync(tmp).size) throw err(502, '服务商返回了空作品');
      sha256 = hash.digest('hex');
      if (commit.sha256 && sha256 !== commit.sha256) throw err(409, '作品内容与已登记的哈希不符');
      return publishArtifact(
        dir,
        job.id,
        aid,
        { ...commit, requestedPath: targetPath },
        tmp,
        destination,
        sha256,
      );
    } catch (e) {
      try {
        const intent = genData(dir).jobs!.find((row) => row.id === job.id)?.saved?.[aid]
          ?.publication;
        if (!intent || safeRel(dir, intent.temporary) !== tmp) fs.rmSync(tmp, { force: true });
      } catch {
        /* 忽略 */
      }
      throw e;
    }
  }

  async function ensureCanvasNode(
    dir: string,
    job: GenerationJob,
    commit: SavedArtifact,
  ): Promise<string | null> {
    const { canvas } = core.canvasOf(dir);
    const existingNode =
      canvas.nodes.find((n) => n.asset === commit.path) ||
      (commit.node ? canvas.nodes.find((n) => n.id === commit.node) : undefined);
    let nodeId = existingNode?.id || null;
    if (!nodeId && commit.path) {
      const r2 = await core.updateCanvas(
        dir,
        { addNodes: [{ asset: commit.path, ...(job.prompt ? { prompt: job.prompt } : {}) }] },
        { actor: 'agent' },
      );
      nodeId =
        r2.created?.[0] ||
        core.canvasOf(dir).canvas.nodes.find((n) => n.asset === commit.path)?.id ||
        null;
    }
    return nodeId;
  }

  async function linkDeriveEdges(dir: string, job: GenerationJob, commit: SavedArtifact) {
    const { canvas } = core.canvasOf(dir);
    const assets = genData(dir).assets || [];
    const fromPaths = (job.inputs || [])
      .map((id) => assets.find((a) => a.id === id)?.path)
      .filter((p): p is string => Boolean(p));
    const fromIds = [
      ...new Set(
        fromPaths
          .map((assetPath) => canvas.nodes.find((n) => n.asset === assetPath)?.id)
          .filter((id): id is string => Boolean(id)),
      ),
    ];
    const commitNodeId = commit.node;
    const sourceAsset = fromPaths[0];
    const sourceNodeId = sourceAsset && canvas.nodes.find((n) => n.asset === sourceAsset)?.id;
    if (!commitNodeId || !fromIds.length) return { sourceAsset, sourceNodeId };
    const existingEdges = Array.isArray(canvas.edges) ? canvas.edges : [];
    const missingEdges = fromIds
      .filter(
        (fromId) =>
          !existingEdges.some(
            (e) => e.from === fromId && e.to === commitNodeId && e.kind === 'derive',
          ),
      )
      .map((fromId) => ({ from: fromId, to: commitNodeId, kind: 'derive' }));
    if (missingEdges.length) {
      await core.updateCanvas(dir, { link: missingEdges }, { actor: 'agent' });
    }
    return { sourceAsset, sourceNodeId };
  }

  /** 4-phase idempotent artifact commit: pending -> downloaded (relPath, sha256) -> node_created (nodeId) -> committed (edgesLinked). */
  async function commitSlot(
    dir: string,
    providerId: string,
    art: ProviderRuntimeArtifact,
    job: GenerationJob,
    aid: string,
    existing?: SavedArtifact,
    targetPath?: string,
  ): Promise<SavedArtifact> {
    let commit: SavedArtifact = existing ? { ...existing } : { phase: 'pending' };
    if (!commit.phase) {
      commit.phase = commit.node
        ? commit.edgesLinked
          ? 'committed'
          : 'node_created'
        : commit.path
          ? 'downloaded'
          : 'pending';
    }
    if (commit.publication) {
      const intent = commit.publication;
      const file = safeRel(dir, intent.path);
      const tmp = safeRel(dir, intent.temporary);
      if (
        path.dirname(file) !== path.dirname(tmp) ||
        !/^\.gen-[\da-f-]{36}\.part$/.test(path.basename(tmp))
      )
        throw err(409, '作品发布记录无效');
      if (fs.existsSync(tmp)) {
        if (!(await validArtifact(tmp, intent.sha256))) throw err(409, '暂存作品摘要不符');
        commit = publishArtifact(dir, job.id, aid, commit, tmp, file, intent.sha256);
      } else {
        // Rename consumed the temporary file. The normal checks below verify or
        // re-download the exact bytes before any canvas changes.
        commit = {
          phase: 'downloaded',
          path: intent.path,
          sha256: intent.sha256,
          requestedPath: commit.requestedPath,
        };
      }
      persistSavedSlot(dir, job.id, aid, commit);
    }

    // Phase 1: pending -> downloaded (relPath, sha256)
    const local = commit.path && safeRel(dir, commit.path);
    if (
      targetPath &&
      local &&
      (safeRel(dir, targetPath) === local || targetPath === commit.requestedPath)
    )
      targetPath = undefined;
    const needDownload =
      commit.phase === 'pending' ||
      Boolean(targetPath) ||
      !local ||
      !(await validArtifact(local, commit.sha256));
    if (needDownload) {
      const staged = stagedFile(dir, job.id, aid);
      const source = staged ? { ...art, data: fs.readFileSync(staged) } : art;
      commit = await downloadArtifactFile(dir, providerId, source, job, aid, commit, targetPath);
      persistSavedSlot(dir, job.id, aid, commit);
    }

    // Phase 2: downloaded -> node_created (nodeId)
    if (commit.phase === 'downloaded' && commit.path) {
      try {
        const nodeId = await ensureCanvasNode(dir, job, commit);
        if (!nodeId) throw new Error('画布未返回产物节点');
        commit = { ...commit, phase: 'node_created', node: nodeId, error: undefined };
        persistSavedSlot(dir, job.id, aid, commit);
      } catch (e: unknown) {
        const msg = errorMessage(e);
        log(`取件建节点失败：${msg}`);
        commit = { ...commit, error: `建节点失败：${msg}` };
        persistSavedSlot(dir, job.id, aid, commit);
        return commit;
      }
    }

    // Phase 3: node_created -> committed (edgesLinked)
    if (commit.phase === 'node_created') {
      try {
        if (!commit.path || !commit.node || !commit.sha256)
          throw err(409, '生成产物提交记录不完整');
        const source = await linkDeriveEdges(dir, job, commit);
        const { size, aspectRatio } = job.request?.parameters ?? {};
        const model = job.model ?? job.request?.providerSelection?.model;
        const kind = art.kind === 'file' || art.kind === 'text' ? 'other' : art.kind;
        const slot = JSON.stringify([job.id, aid, commit.path]);
        core.recordProduct?.(dir, {
          id: 'gen_' + crypto.createHash('sha256').update(slot).digest('hex'),
          pack: 'generation',
          kind,
          file: commit.path,
          name: path.basename(commit.path),
          productFileHash: commit.sha256,
          nodeId: commit.node,
          jobId: job.id,
          ...source,
          specKey: JSON.stringify([kind, model ?? null, size ?? null, aspectRatio ?? null]),
          specLabel: [model, size, aspectRatio].filter(Boolean).join(' · ') || kind,
          width: art.width,
          height: art.height,
          duration: art.durationSeconds,
        });
        commit = persistSavedSlot(dir, job.id, aid, {
          phase: 'committed',
          requestedPath: commit.requestedPath,
          path: commit.path,
          sha256: commit.sha256,
          node: commit.node ?? null,
          edgesLinked: true,
        });
      } catch (e: unknown) {
        const msg = errorMessage(e);
        log(`取件提交失败：${msg}`);
        commit = { ...commit, error: `提交失败：${msg}` };
        persistSavedSlot(dir, job.id, aid, commit);
        return commit;
      }
    }

    if (commit.phase === 'committed') {
      if (commit.error) {
        delete commit.error;
        persistSavedSlot(dir, job.id, aid, commit);
      }
      try {
        const staged = stagedFile(dir, job.id, aid);
        if (staged) fs.unlinkSync(staged);
      } catch (e) {
        log(`暂存文件清理失败：${errorMessage(e)}`);
      }
    }
    return commit;
  }

  function commitArtifact(
    dir: string,
    providerId: string,
    art: ProviderRuntimeArtifact,
    job: GenerationJob,
    aid: string,
    targetPath?: string,
  ): Promise<SavedArtifact> {
    return withSlot(dir, job.id, aid, async () => {
      // Store updates always load the current ledger (its ordinary reads can cache by mtime).
      const current = persistSavedSlot(dir, job.id, aid, (saved) => saved);
      try {
        return await commitSlot(dir, providerId, art, job, aid, current, targetPath);
      } catch (e) {
        return persistSavedSlot(dir, job.id, aid, (saved) => ({
          ...saved,
          error: errorMessage(e),
        }));
      }
    });
  }

  async function saveAll(
    dir: string,
    providerId: string,
    job: GenerationJob,
    artifacts: ProviderRuntimeArtifact[],
    pollNotes: string[] = [],
  ) {
    const order: string[] = [];
    // Reserve anonymous slot IDs against the current ledger, including concurrent polls.
    record(dir, (data) => {
      const row = data.jobs!.find((entry) => entry.id === job.id)!;
      const state = normalizeProviderJobState(row.state);
      if (TERMINAL_STATES.has(state) && state !== 'succeeded') return;
      row.state = 'succeeded';
      row.artifactIds ||= [];
      row.deliveryPending = true;
      for (const [i, art] of artifacts.entries()) {
        const aid = art.remoteId
          ? providerId + SEP + art.remoteId
          : row.artifactIds[i] || providerId + SEP + 'artifact_' + hex();
        row.artifactIds[i] = aid;
        order.push(aid);
      }
      if (pollNotes.length) row.notes = [...new Set([...(row.notes || []), ...pollNotes])];
    });
    if (!order.length) return;
    const stageFailures = new Set<string>();
    for (const [i, art] of artifacts.entries()) {
      const aid = order[i];
      await withSlot(dir, job.id, aid, async () => {
        const source = {
          kind: art.kind,
          mime: art.mime,
          ext: art.ext,
          url: art.url,
          remoteId: art.remoteId,
        };
        // Record both provenance and the expected digest before the atomic staging rename.
        // Recovery can authenticate those bytes even if this host never returns.
        const sha256 = art.data && crypto.createHash('sha256').update(art.data).digest('hex');
        const saved = persistSavedSlot(
          dir,
          job.id,
          aid,
          (current) => {
            if (sha256 && art.data?.length && current.phase === 'pending')
              current.sha256 ??= sha256;
            return current;
          },
          source,
        );
        try {
          if (art.data && saved.phase === 'pending') {
            const staged = stagingPath(resolve(dir), job.id, aid);
            if (!art.data.length) throw err(502, '服务商返回了空作品');
            if (saved.sha256 !== sha256) throw err(409, '暂存作品摘要不符');
            if (!safePath(staged) || !(await validArtifact(staged, sha256)))
              atomicWrite(staged, Buffer.from(art.data));
          }
        } catch (error) {
          persistSavedSlot(dir, job.id, aid, {
            ...saved,
            error: '暂存失败：' + errorMessage(error),
          });
          stageFailures.add(aid);
        }
      });
    }
    record(dir, (data) => {
      const row = data.jobs!.find((entry) => entry.id === job.id)!;
      row.deliveryPending = stageFailures.size > 0;
    });
    for (const [index, art] of artifacts.entries()) {
      const aid = order[index];
      if (!stageFailures.has(aid)) await commitArtifact(dir, providerId, art, job, aid);
    }
  }

  return {
    safeRel,
    dirOf,
    genData,
    reserve,
    record,
    resolveAssetInput,
    validArtifact,
    hasStagedArtifact,
    commitArtifact,
    saveAll,
  };
}

export type GenerationStore = ReturnType<typeof createGenerationStore>;
