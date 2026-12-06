import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { errorCode, errorStatus } from '../adapter/errors.ts';
import { acquireFileLock, atomicWrite, err } from '../project/storage/store.ts';
import {
  content,
  digest,
  extra,
  metadata,
  readPlain,
  safePath,
  CONTENT_FILE_MAX,
} from './validation.ts';
import { AUDIO_MAX, audioBytes, inspectAudio } from './audio.ts';
import type {
  AssetContent,
  AssetItem,
  AssetInput,
  AssetTrashItem,
  AudioInfo,
} from './contracts.ts';

export interface AssetStoreUpdatePatch {
  label?: unknown;
  description?: unknown;
  tags?: unknown;
  path?: unknown;
  revision?: unknown;
  extra?: Record<string, string>;
  content?: AssetContent;
  preview?: AssetItem['preview'];
}

interface StoredAssetRecord {
  version?: number;
  pack: string;
  type: string;
  id: string;
  label: string;
  description?: string;
  tags?: string[];
  path?: string[];
  extra?: Record<string, string>;
  source?: string;
  revision?: string;
  updatedAt?: string;
  contentHash?: string;
  alternatePayload?: true;
  audio?: AudioInfo;
  preview?: AssetItem['preview'];
}

// 16 extra fields may each hold 20,000 UTF-16 units, including JSON escapes.
const RECORD_MAX = 2 * 1024 * 1024;
function payloadFile(dir: string, audio: boolean, alternate?: boolean) {
  return path.join(dir, (alternate ? 'content.next' : 'content') + (audio ? '.bin' : '.json'));
}

export function createAssetStore(root: string) {
  root = path.resolve(root);
  const location = (pack: string, type: string) => {
    if (
      !/^[a-z][a-z0-9-]{0,63}$/.test(pack) ||
      !new RegExp('^' + pack + '\\.[a-z][a-z0-9.-]{0,63}$').test(type)
    )
      throw err(400, '资产命名空间无效');
    return path.join(root, pack, type);
  };
  function identity(
    pack: string,
    type: string,
    id: string,
    value?: { source: string; key: string },
  ) {
    if (!/^a_[a-f0-9]{64}$/.test(id)) throw err(400, '不是外部资产 ID');
    const dir = path.join(location(pack, type), 'identities'),
      file = path.join(dir, id + '.json');
    if (value && !safePath(file)) {
      safePath(dir, true);
      fs.mkdirSync(dir, { recursive: true });
      atomicWrite(file, JSON.stringify(value));
    }
    const row = JSON.parse(readPlain(file, 16384));
    if (id !== 'a_' + digest([pack, type, row.source, row.key])) throw err(409, '外部资产身份损坏');
    return row;
  }
  const entry = (pack: string, type: string, id: string) => {
    if (!/^m_[a-f0-9]{32}$/.test(id)) throw err(400, '不是托管资产 ID');
    return path.join(location(pack, type), 'entries', id);
  };
  function load(pack: string, type: string, id: string, full = false): AssetItem {
    const dir = entry(pack, type, id);
    return readRevision(dir, (r) => {
      if (
        r.version !== 1 ||
        r.id !== id ||
        r.pack !== pack ||
        r.type !== type ||
        r.source !== 'managed'
      )
        throw err(409, '资产记录身份不符');
      const item: AssetItem = {
        id,
        ...metadata(r),
        source: 'managed',
        revision: r.revision,
        updatedAt: r.updatedAt,
        extra: extra(r.extra),
        ...(r.audio ? { audio: r.audio } : {}),
        ...(r.preview ? { preview: r.preview } : {}),
      };
      if (full) {
        if (r.audio) readBinary(dir, r);
        else {
          item.content = content(
            JSON.parse(readPlain(payloadFile(dir, false, r.alternatePayload), CONTENT_FILE_MAX)),
          );
          if (digest(item.content) !== r.contentHash) throw err(409, '资产正文哈希不符');
        }
      }
      return item;
    });
  }
  function readRevision<T>(dir: string, read: (r: StoredAssetRecord) => T): T {
    const file = path.join(dir, 'record.json');
    let raw = readPlain(file, RECORD_MAX);
    for (let i = 0; ; i++) {
      try {
        return read(JSON.parse(raw));
      } catch (error) {
        // A writer may have retired this payload since we opened its record.
        const current = readPlain(file, RECORD_MAX);
        if (raw === current) throw error;
        if (i >= 3) throw err(409, '资产正在更新，请重试');
        raw = current;
      }
    }
  }
  function binary(pack: string, type: string, id: string) {
    const dir = entry(pack, type, id);
    return readRevision(dir, (r) => {
      if (r.pack !== pack || r.type !== type || r.id !== id) throw err(409, '资产记录身份不符');
      return readBinary(dir, r);
    });
  }
  function readBinary(dir: string, r: StoredAssetRecord) {
    if (!r.audio) throw err(404, '资产没有音频正文');
    const abs = payloadFile(dir, true, r.alternatePayload);
    if (!safePath(abs)) throw err(404, '音频正文不存在');
    const fd = fs.openSync(abs, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0));
    let data: Buffer;
    try {
      const st = fs.fstatSync(fd);
      if (!st.isFile() || st.nlink !== 1 || st.size > AUDIO_MAX) throw err(403, '音频文件不安全');
      data = fs.readFileSync(fd);
    } finally {
      fs.closeSync(fd);
    }
    const hash = digest(data.toString('base64'));
    if (
      hash !== r.contentHash ||
      createHash('sha256').update(data).digest('hex') !== r.audio.sha256 ||
      data.length !== r.audio.bytes
    )
      throw err(409, '样音内容已变化，需重新登记');
    return { abs, data, audio: r.audio, extra: extra(r.extra), id: r.id, label: r.label };
  }
  function list(pack: string, type: string, limit = Infinity) {
    const dir = path.join(location(pack, type), 'entries');
    if (!safePath(dir, true)) return [];
    const items: AssetItem[] = [];
    for (const id of fs.readdirSync(dir).sort()) {
      if (items.length >= limit) break;
      if (!/^m_[a-f0-9]{32}$/.test(id)) continue;
      try {
        items.push(load(pack, type, id));
      } catch (error) {
        if (errorCode(error) !== 'ENOENT' && errorStatus(error) !== 404) throw error;
      }
    }
    return items;
  }
  function count(pack: string, type: string): number {
    const dir = path.join(location(pack, type), 'entries');
    if (!safePath(dir, true)) return 0;
    let total = 0;
    for (const id of fs.readdirSync(dir)) {
      if (!/^m_[a-f0-9]{32}$/.test(id)) continue;
      if (safePath(path.join(dir, id, 'record.json'))) total++;
    }
    return total;
  }
  function locked<T>(pack: string, type: string, fn: () => T): T {
    const dir = location(pack, type);
    safePath(dir, true);
    fs.mkdirSync(dir, { recursive: true });
    safePath(dir, true);
    const lock = path.join(dir, '.lock');
    const release = acquireFileLock(lock, () => err(409, '资产库正在更新，请重试'));
    try {
      return fn();
    } finally {
      release();
    }
  }
  function checkVersionContent(pack: string, type: string, id: string, hash: string | undefined) {
    const ledger = path.join(location(pack, type), 'versions', id + '.json');
    if (safePath(ledger) && JSON.parse(readPlain(ledger, 16384)).contentHash !== hash)
      throw err(409, '该资产版本已绑定正文，请登记新版本');
  }
  function register(
    pack: string,
    type: string,
    value: AssetInput,
    preview?: AssetItem['preview'],
    versionKey?: string,
  ) {
    const bytes = value.content.kind === 'binary' ? audioBytes(value.content) : null;
    const audio =
      bytes && value.content.kind === 'binary'
        ? inspectAudio(bytes, value.content.mime)
        : undefined;
    const info = metadata(value),
      fields = extra(value.extra);
    return locked(pack, type, () => {
      const id =
        'm_' +
        (versionKey
          ? digest([pack, type, versionKey]).slice(0, 32)
          : randomUUID().replaceAll('-', ''));
      const dir = entry(pack, type, id),
        parent = path.dirname(dir);
      const contentHash = bytes ? digest(bytes.toString('base64')) : digest(value.content);
      if (versionKey) {
        // 版本键由包校验器给出。账本先写，失败只预留该内容；重试同内容可恢复，不能换正文。
        // 删除条目不删除账本，防止同一个版本后来指向另一份内容。
        const ledgerDir = path.join(location(pack, type), 'versions'),
          ledger = path.join(ledgerDir, id + '.json');
        safePath(ledgerDir, true);
        fs.mkdirSync(ledgerDir, { recursive: true });
        if (safePath(ledger)) {
          const old = JSON.parse(readPlain(ledger, 16384));
          if (old.versionKey !== versionKey || old.contentHash !== contentHash)
            throw err(409, '该资产版本已登记其它内容，请增加版本号');
        } else atomicWrite(ledger, JSON.stringify({ versionKey, contentHash }));
        if (safePath(dir, true)) {
          const existing = load(pack, type, id, true);
          const record = JSON.parse(readPlain(path.join(dir, 'record.json'), RECORD_MAX));
          if (record.contentHash !== contentHash) throw err(409, '已登记版本内容不一致');
          return existing;
        }
      }
      safePath(parent, true);
      fs.mkdirSync(parent, { recursive: true });
      const stage = path.join(parent, '.' + id);
      // An interrupted registration owns this unpublished sibling. Only discard
      // our known stage files under the type lock before retrying the same version.
      if (versionKey && safePath(stage, true)) {
        const files = fs.readdirSync(stage);
        for (const name of files) {
          const staged = /^\.(.+)\.\d+\.[a-f0-9]{6}\.tmp$/.exec(name)?.[1] ?? name;
          if (
            !['record.json', 'content.bin', 'content.json'].includes(staged) ||
            !safePath(path.join(stage, name))
          )
            throw err(409, '未完成的资产暂存目录包含未知文件');
        }
        for (const name of files) fs.unlinkSync(path.join(stage, name));
        fs.rmdirSync(stage);
      }
      fs.mkdirSync(stage);
      const row = {
        version: 1,
        pack,
        type,
        id,
        ...info,
        extra: fields,
        source: 'managed',
        revision: '1',
        updatedAt: new Date().toISOString(),
        contentHash,
        ...(audio ? { audio } : {}),
        ...(preview ? { preview } : {}),
      };
      try {
        if (bytes) atomicWrite(path.join(stage, 'content.bin'), bytes);
        else atomicWrite(path.join(stage, 'content.json'), JSON.stringify(value.content));
        atomicWrite(path.join(stage, 'record.json'), JSON.stringify(row));
        safePath(dir, true);
        fs.renameSync(stage, dir);
      } catch (e: unknown) {
        // 只清理本次创建的两个文件，保留已有资产和任何异常目录供人工检查。
        for (const name of ['content.json', 'content.bin', 'record.json']) {
          const f = path.join(stage, name);
          if (safePath(f)) fs.unlinkSync(f);
        }
        fs.rmdirSync(stage);
        throw e;
      }
      return load(pack, type, id, true);
    });
  }
  function update(pack: string, type: string, id: string, patch: AssetStoreUpdatePatch) {
    return locked(pack, type, () => {
      const dir = entry(pack, type, id),
        file = path.join(dir, 'record.json');
      const old = load(pack, type, id, true);
      const r = JSON.parse(readPlain(file, RECORD_MAX)) as StoredAssetRecord;
      const touchesPayload =
        patch.tags !== undefined ||
        patch.extra !== undefined ||
        patch.content !== undefined ||
        patch.preview !== undefined;
      if (touchesPayload && patch.revision === undefined)
        throw err(409, '修改资产正文或配对字段需要提供最新修订（revision）');
      if (patch.revision !== undefined && patch.revision !== old.revision)
        throw err(409, '资产修订已变化，请刷新后重试');
      const info = metadata({
        ...old,
        ...Object.fromEntries(
          (['label', 'description', 'tags', 'path'] as const)
            .filter((k) => patch[k] !== undefined)
            .map((k) => [k, patch[k]]),
        ),
      });
      const nextExtra =
        patch.extra !== undefined
          ? { ...(old.extra || {}), ...extra(patch.extra) }
          : { ...(old.extra || {}) };
      for (const k of Object.keys(nextExtra)) if (nextExtra[k] === '') delete nextExtra[k];
      extra(nextExtra);
      let nextHash = r.contentHash;
      let nextAudio = r.audio;
      const nextPreview = patch.preview !== undefined ? patch.preview : r.preview;
      let alternate = r.alternatePayload;
      if (patch.content !== undefined) {
        let data: string | Buffer;
        if (patch.content.kind === 'binary') {
          data = audioBytes(patch.content);
          nextAudio = inspectAudio(data, patch.content.mime);
          nextHash = digest(data.toString('base64'));
        } else {
          const checked = content(patch.content);
          nextAudio = undefined;
          nextHash = digest(checked);
          data = JSON.stringify(checked);
        }
        checkVersionContent(pack, type, id, nextHash);
        if (nextHash !== r.contentHash) {
          alternate = r.alternatePayload ? undefined : true;
          const nextFile = payloadFile(dir, !!nextAudio, alternate);
          safePath(nextFile);
          atomicWrite(nextFile, data);
        }
      }
      const row = {
        version: 1,
        pack,
        type,
        id,
        ...info,
        extra: nextExtra,
        source: 'managed',
        revision: String(Number(old.revision) + 1),
        updatedAt: new Date().toISOString(),
        contentHash: nextHash,
        alternatePayload: alternate,
        ...(nextAudio ? { audio: nextAudio } : {}),
        ...(nextPreview ? { preview: nextPreview } : {}),
      };
      atomicWrite(file, JSON.stringify(row));
      // The record is the commit point. Cleanup failures cannot undo a committed revision.
      if (alternate !== r.alternatePayload) {
        const obsolete = payloadFile(dir, !!r.audio, r.alternatePayload);
        try {
          if (safePath(obsolete)) fs.unlinkSync(obsolete);
        } catch (error) {
          process.emitWarning('资产已更新，旧正文清理失败：' + String(error));
        }
      }
      return load(pack, type, id, true);
    });
  }
  function remove(pack: string, type: string, id: string, revision?: unknown) {
    return locked(pack, type, () => {
      const old = load(pack, type, id, true),
        dir = entry(pack, type, id);
      if (revision !== undefined && revision !== old.revision) throw err(409, '资产修订已变化');
      const archive = path.join(location(pack, type), 'trash');
      safePath(archive, true);
      fs.mkdirSync(archive, { recursive: true });
      const recoveryId = id + '-' + randomUUID(),
        dest = path.join(archive, recoveryId);
      safePath(dest, true);
      safePath(dir, true);
      fs.renameSync(dir, dest);
      return { id, removed: true, recoveryId };
    });
  }
  function listTrash(pack: string, type: string): AssetTrashItem[] {
    const archive = path.join(location(pack, type), 'trash');
    if (!safePath(archive, true)) return [];
    const rows: AssetTrashItem[] = [];
    for (const recoveryId of fs.readdirSync(archive)) {
      const m = /^(m_[a-f0-9]{32})-[a-zA-Z0-9-]{1,64}$/.exec(recoveryId);
      if (!m) continue;
      const dir = path.join(archive, recoveryId);
      if (!safePath(dir, true)) continue;
      const recFile = path.join(dir, 'record.json');
      if (!safePath(recFile)) continue;
      try {
        const r = JSON.parse(readPlain(recFile, RECORD_MAX));
        if (
          r.version !== 1 ||
          r.id !== m[1] ||
          r.pack !== pack ||
          r.type !== type ||
          r.source !== 'managed'
        )
          continue;
        const st = fs.statSync(dir);
        rows.push({
          recoveryId,
          id: r.id,
          ...metadata(r),
          source: 'managed',
          revision: r.revision,
          updatedAt: r.updatedAt,
          deletedAt: st.mtime.toISOString(),
          extra: extra(r.extra),
          ...(r.audio ? { audio: r.audio } : {}),
          ...(r.preview ? { preview: r.preview } : {}),
        });
      } catch {
        /* skip corrupt trash entry */
      }
    }
    return rows.sort((a, b) => (b.deletedAt || '').localeCompare(a.deletedAt || ''));
  }
  function restore(pack: string, type: string, recoveryId: string): AssetItem {
    const m = /^(m_[a-f0-9]{32})-[a-zA-Z0-9-]{1,64}$/.exec(recoveryId);
    if (!m) throw err(400, 'recoveryId 无效');
    return locked(pack, type, () => {
      const archive = path.join(location(pack, type), 'trash'),
        src = path.join(archive, recoveryId);
      if (!safePath(src, true)) throw err(404, '回收条目不存在');
      const r = JSON.parse(readPlain(path.join(src, 'record.json'), RECORD_MAX));
      if (
        r.version !== 1 ||
        r.id !== m[1] ||
        r.pack !== pack ||
        r.type !== type ||
        r.source !== 'managed'
      )
        throw err(409, '回收记录身份不符');
      checkVersionContent(pack, type, r.id, r.contentHash);
      if (r.audio) {
        if (!safePath(payloadFile(src, true, r.alternatePayload)))
          throw err(409, '回收音频正文缺失');
        readBinary(src, r);
      } else {
        const parsed = content(
          JSON.parse(readPlain(payloadFile(src, false, r.alternatePayload), CONTENT_FILE_MAX)),
        );
        if (digest(parsed) !== r.contentHash) throw err(409, '回收资产正文哈希不符');
      }
      const dest = entry(pack, type, r.id),
        entriesDir = path.dirname(dest);
      safePath(entriesDir, true);
      fs.mkdirSync(entriesDir, { recursive: true });
      if (safePath(dest, true)) throw err(409, '资产库已存在同 ID 条目，无法恢复');
      fs.renameSync(src, dest);
      return load(pack, type, r.id, true);
    });
  }
  function purgeTrash(
    pack: string,
    type: string,
    recoveryId?: string,
  ): { purged: number; recoveryId?: string } {
    if (recoveryId !== undefined && !/^(m_[a-f0-9]{32})-[a-zA-Z0-9-]{1,64}$/.test(recoveryId)) {
      throw err(400, 'recoveryId 无效');
    }
    return locked(pack, type, () => {
      const archive = path.join(location(pack, type), 'trash');
      if (!safePath(archive, true)) {
        if (recoveryId !== undefined) throw err(404, '回收条目不存在');
        return { purged: 0 };
      }
      const removeEntryDir = (target: string) => {
        const recFile = path.join(target, 'record.json');
        if (safePath(recFile)) {
          const r = JSON.parse(readPlain(recFile, RECORD_MAX));
          if (r.pack !== pack || r.type !== type || r.source !== 'managed')
            throw err(409, '回收记录身份不符');
        }
        for (const child of fs.readdirSync(target)) {
          safePath(path.join(target, child));
        }
        fs.rmSync(target, { recursive: true, force: true });
      };
      if (recoveryId !== undefined) {
        const target = path.join(archive, recoveryId);
        if (!safePath(target, true)) throw err(404, '回收条目不存在');
        removeEntryDir(target);
        return { purged: 1, recoveryId };
      }
      let purged = 0;
      for (const name of fs.readdirSync(archive)) {
        if (!/^(m_[a-f0-9]{32})-[a-zA-Z0-9-]{1,64}$/.test(name)) continue;
        const target = path.join(archive, name);
        if (!safePath(target, true)) continue;
        removeEntryDir(target);
        purged++;
      }
      return { purged };
    });
  }
  return {
    root,
    list,
    count,
    load,
    register,
    update,
    remove,
    listTrash,
    restore,
    purgeTrash,
    identity,
    binary,
  };
}
