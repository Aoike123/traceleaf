import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { compositionPath } from '../../shared/document.ts';

export const contentHash = (value: string | Buffer) =>
  createHash('sha256').update(value).digest('hex');
const COMPOSITION_ERROR_STATUS: Record<string, number> = {
  access_denied: 403,
  missing_layer: 404,
  invalid_path: 400,
  invalid_command: 400,
  invalid_file: 400,
  bad_request: 400,
};
export const compositionError = (code: string, message: string): never => {
  throw Object.assign(new Error(message), { code, status: COMPOSITION_ERROR_STATUS[code] ?? 409 });
};
export type CompositionAccess = (file: string, action: 'read' | 'write') => void;
export function checkedPath(root: string, rel: string) {
  if (!compositionPath(rel)) return compositionError('invalid_path', '需要安全的项目相对路径');
  let current = root;
  for (const part of rel.split('/')) {
    current = path.join(current, part);
    const st = fs.lstatSync(current, { throwIfNoEntry: false });
    if (st?.isSymbolicLink() || (st?.isFile() && st.nlink !== 1))
      compositionError('invalid_path', '合成内容不能通过链接访问');
    if (current !== path.join(root, rel) && st && !st.isDirectory())
      compositionError('invalid_path', '路径的父级不是目录');
  }
  return current;
}
export function contentPath(
  root: string,
  rel: string,
  action: 'read' | 'write',
  authorize: CompositionAccess,
) {
  if (
    !compositionPath(rel) ||
    rel.split('/').some((part) => part.startsWith('.') || part.toLowerCase() === 'node_modules')
  )
    return compositionError('invalid_path', '合成文件须位于普通项目内容目录');
  authorize(rel, action);
  return checkedPath(root, rel);
}
export function readBytes(abs: string, max = 4 * 1024 * 1024): Buffer | null {
  const st = fs.lstatSync(abs, { throwIfNoEntry: false });
  if (!st) return null;
  if (!st.isFile() || st.isSymbolicLink() || st.nlink !== 1 || st.size > max)
    return compositionError('invalid_file', '文件不是安全普通文件或超出读取预算');
  return fs.readFileSync(abs);
}
const WAIT_BUF = new Int32Array(new SharedArrayBuffer(4));
const RENAME_RETRY_MS = [5, 10, 20, 40, 80];
const isTransientFsErr = (e: unknown): boolean => {
  const code = (e as NodeJS.ErrnoException | null | undefined)?.code;
  return code === 'EPERM' || code === 'EBUSY' || code === 'EACCES';
};
const sleepSync = (ms: number) => {
  try {
    Atomics.wait(WAIT_BUF, 0, 0, ms);
  } catch {
    /* ignore */
  }
};

export function durableFile(abs: string, bytes: Buffer | string) {
  const temp = abs + '.' + randomUUID() + '.tmp';
  let fd: number | undefined;
  try {
    fd = fs.openSync(temp, 'wx');
    fs.writeFileSync(fd, bytes);
    fs.fsyncSync(fd);
    fs.closeSync(fd);
    fd = undefined;
    for (let attempt = 0; ; attempt++) {
      try {
        fs.renameSync(temp, abs);
        return;
      } catch (e) {
        if (!isTransientFsErr(e) || attempt >= RENAME_RETRY_MS.length) throw e;
        sleepSync(RENAME_RETRY_MS[attempt]);
      }
    }
  } finally {
    if (fd !== undefined) {
      try {
        fs.closeSync(fd);
      } catch {
        /* ignore */
      }
    }
    if (fs.existsSync(temp)) {
      try {
        fs.unlinkSync(temp);
      } catch {
        /* ignore */
      }
    }
  }
}
