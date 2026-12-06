// 普通项目文件是合成与源码的本体。此服务不执行源码，也不绕过调用方的节点/组权限。
import fs from 'node:fs';
import path from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { compositionPath, parseComposition } from '../../shared/document.ts';
import type { Composition } from '../../shared/document.ts';
import { applyCompositionCommands } from '../../shared/commands.ts';
import type { CompositionCommand } from '../../shared/commands.ts';
import type { WorkspaceStoragePort } from './workspace.ts';
import { createCompositionTransactions } from './transactions.ts';
import { contentPath } from './files.ts';

const hash = (s: string | Buffer) => createHash('sha256').update(s).digest('hex');
const ERROR_STATUS: Record<string, number> = {
  access_denied: 403,
  invalid_path: 400,
  invalid_document: 400,
  invalid_source: 400,
  invalid_range: 400,
  composition_budget: 400,
  source_budget: 413,
  document_budget: 413,
  composition_cycle: 409,
  revision_conflict: 409,
};
const fail = (code: string, message: string, status = ERROR_STATUS[code] ?? 409): never => {
  throw Object.assign(new Error(message), { code, status });
};
const MAX_DOCUMENT_BYTES = 4 * 1024 * 1024;
const normalizePosix = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
const pathKey = (p: string) => {
  const norm = normalizePosix(p);
  return process.platform === 'win32' ? norm.toLowerCase() : norm;
};
export interface CompositionSnapshot {
  path: string;
  hash: string;
  text: string;
  document: Composition;
}
export interface CompositionAccess {
  (file: string, action: 'read' | 'write'): void;
}

export function createCompositionDocuments(
  project: string,
  authorize: CompositionAccess,
  storage?: WorkspaceStoragePort,
) {
  const root = fs.realpathSync(project);
  if (typeof authorize !== 'function') fail('access_denied', '合成服务必须提供权限校验');
  const transactions = createCompositionTransactions(root, authorize, { storage });
  function file(rel: string, action: 'read' | 'write') {
    return contentPath(root, rel, action, authorize);
  }
  function read(rel: string): CompositionSnapshot {
    if (!/\.composition\.json$/i.test(rel)) fail('invalid_path', '需要 .composition.json 文件');
    const abs = file(rel, 'read'),
      st = fs.statSync(abs);
    if (!st.isFile() || st.size > MAX_DOCUMENT_BYTES)
      fail('invalid_document', '合成文档不是文件或超过 4 MiB');
    const text = fs.readFileSync(abs, 'utf8');
    return { path: rel, hash: hash(text), text, document: parseComposition(JSON.parse(text)) };
  }
  function graph(rel: string) {
    const documents = new Map<string, CompositionSnapshot>(),
      sources = new Map<string, { path: string; kind: string }>();
    let count = 0;
    function walk(p: string, stack: string[], stackKeys: string[]) {
      const key = pathKey(p);
      if (stackKeys.includes(key))
        fail('composition_cycle', '合成循环引用：' + [...stack, p].join(' → '));
      if (documents.has(key)) return;
      if (stack.length >= 32 || ++count > 256) fail('composition_budget', '合成依赖超出预算');
      const snapshot = read(p);
      documents.set(key, snapshot);
      for (const source of Object.values(snapshot.document.sources)) {
        if (source.kind === 'composition') walk(source.path, [...stack, p], [...stackKeys, key]);
        else {
          const abs = file(source.path, 'read');
          if (!fs.statSync(abs).isFile()) fail('invalid_source', '来源不是文件：' + source.path);
          sources.set(pathKey(source.path), { path: source.path, kind: source.kind });
        }
      }
    }
    walk(rel, [], []);
    return { documents, sources };
  }
  function source(rel: string, sourceId: string, { offset = 0, limit = 12000 } = {}) {
    const doc = read(rel),
      value = doc.document.sources[sourceId];
    if (!value) return fail('invalid_source', `目标源码来源不存在：${sourceId}`, 404);
    if (value.kind !== 'code') return fail('invalid_source', '目标不是源码来源', 400);
    if (
      !Number.isInteger(offset) ||
      offset < 0 ||
      !Number.isInteger(limit) ||
      limit < 1 ||
      limit > 24000
    )
      fail('invalid_range', '源码分页参数无效');
    const abs = file(value.path, 'read'),
      st = fs.statSync(abs);
    if (st.size > MAX_DOCUMENT_BYTES) fail('source_budget', '单个源码文件超过 4 MiB');
    const text = fs.readFileSync(abs, 'utf8');
    const body = text.slice(offset, offset + limit);
    return {
      path: value.path,
      export: value.export,
      hash: hash(text),
      text: body,
      offset,
      next: offset + body.length < text.length ? offset + body.length : null,
    };
  }
  // 单文档与源码批次共用事务锁及恢复机制。
  function write(rel: string, document: Composition, expected: string | null) {
    if (!/\.composition\.json$/i.test(rel)) fail('invalid_path', '需要 .composition.json 文件');
    const value = parseComposition(document),
      text = JSON.stringify(value, null, 2) + '\n';
    if (Buffer.byteLength(text) > MAX_DOCUMENT_BYTES) fail('document_budget', '合成文档超过 4 MiB');
    const previous = transactions.consistent(() =>
      fs.existsSync(file(rel, 'read')) ? read(rel) : null,
    );
    if ((previous?.hash ?? null) !== expected) fail('revision_conflict', '合成已变化，请重新读取');
    const receipt = transactions.commit('write-' + randomUUID(), [{ path: rel, expected, text }]);
    return {
      snapshot: transactions.consistent(() => read(rel)),
      receipt,
      undo: previous ? { document: previous.document, expected: hash(text) } : null,
    };
  }
  function update(rel: string, expected: string, commands: CompositionCommand[]) {
    const before = transactions.consistent(() => read(rel));
    if (before.hash !== expected) fail('revision_conflict', '合成已变化，请重新读取');
    return write(rel, applyCompositionCommands(before.document, commands), expected);
  }
  return {
    read: (rel: string) => transactions.consistent(() => read(rel)),
    graph: (rel: string) => transactions.consistent(() => graph(rel)),
    source: (...args: Parameters<typeof source>) => transactions.consistent(() => source(...args)),
    write,
    update,
    commit: transactions.commit,
    undo: transactions.undo,
    recover: transactions.recover,
    consistent: transactions.consistent,
  };
}
