import { compositionPath } from '../../../shared/document.ts';
import { fail, normalizePosix } from './types.ts';
import { isPlainObj } from './validators.ts';

export const MAX_SOURCE_FILE_BYTES = 4 * 1024 * 1024;
export const SOURCE_SPLIT_HINT_BYTES = 4096;

export interface SourceEditOp {
  old_text: string;
  new_text: string;
}

export interface NormalizedSourceFileInput {
  path: string;
  expected: string | null;
  text?: string;
  edits?: SourceEditOp[];
}

export function validateSourceFilesInput(
  rawFiles: unknown,
):
  | { ok: true; files: NormalizedSourceFileInput[] }
  | { ok: false; error: ReturnType<typeof fail> } {
  if (!Array.isArray(rawFiles) || !rawFiles.length) {
    return { ok: false, error: fail('bad_request', 'files 不能为空') };
  }
  if (rawFiles.length > 50) {
    return { ok: false, error: fail('bad_request', 'files 一次最多 50 个文件') };
  }
  const files: NormalizedSourceFileInput[] = [];
  const seenPaths = new Set<string>();
  for (let i = 0; i < rawFiles.length; i++) {
    const f = rawFiles[i];
    if (
      !isPlainObj(f) ||
      typeof f.path !== 'string' ||
      !f.path.trim() ||
      (f.expected_hash !== null && typeof f.expected_hash !== 'string')
    ) {
      return {
        ok: false,
        error: fail(
          'bad_request',
          'files 每项须包含非空 path、expected_hash（string 或 null），并在 text 与 edits 之间二选一',
        ),
      };
    }
    if (Object.keys(f).some((k) => !['path', 'expected_hash', 'text', 'edits'].includes(k))) {
      return {
        ok: false,
        error: fail('bad_request', 'files 每项只能包含 path、expected_hash、text、edits'),
      };
    }
    const hasText = f.text !== undefined;
    const hasEdits = f.edits !== undefined;
    if (hasText && hasEdits) {
      return {
        ok: false,
        error: fail('bad_request', 'files 每项只能在 text 与 edits 之间二选一，不能同时提供'),
      };
    }
    if (!hasText && !hasEdits) {
      return {
        ok: false,
        error: fail('bad_request', 'files 每项必须提供 text（整文件写入）或 edits（局部替换）'),
      };
    }
    const normPath = normalizePosix(f.path.trim());
    if (!normPath) {
      return { ok: false, error: fail('bad_request', 'files 每项的 path 不能为空') };
    }
    if (
      !compositionPath(normPath) ||
      normPath.split('/').some((part) => part.startsWith('.') || part === 'node_modules')
    ) {
      return { ok: false, error: fail('invalid_path', `files 路径无效：${normPath}`) };
    }
    const lower = normPath.toLowerCase();
    if (seenPaths.has(lower)) {
      return { ok: false, error: fail('bad_request', `files 包含重复路径：${normPath}`) };
    }
    seenPaths.add(lower);

    if (hasText) {
      if (typeof f.text !== 'string') {
        return { ok: false, error: fail('bad_request', `files[${i}].text 必须是字符串`) };
      }
      if (Buffer.byteLength(f.text, 'utf8') > MAX_SOURCE_FILE_BYTES) {
        return {
          ok: false,
          error: fail('source_budget', `源码文件超过 4 MiB 上限：${normPath}`),
        };
      }
      files.push({ path: normPath, expected: f.expected_hash, text: f.text });
      continue;
    }

    if (f.expected_hash === null) {
      return {
        ok: false,
        error: fail('bad_request', '新建文件（expected_hash: null）请传 text，不能传 edits'),
      };
    }
    if (!Array.isArray(f.edits) || !f.edits.length || f.edits.length > 50) {
      return {
        ok: false,
        error: fail('bad_request', `files[${i}].edits 须为 1–50 条局部替换数组`),
      };
    }
    const edits: SourceEditOp[] = [];
    for (let j = 0; j < f.edits.length; j++) {
      const ed = f.edits[j];
      if (!isPlainObj(ed)) {
        return {
          ok: false,
          error: fail('bad_request', `files[${i}].edits[${j}] 必须是对象`),
        };
      }
      if (Object.keys(ed).some((k) => k !== 'old_text' && k !== 'new_text')) {
        return {
          ok: false,
          error: fail('bad_request', `files[${i}].edits[${j}] 只能包含 old_text 和 new_text`),
        };
      }
      if (
        typeof ed.old_text !== 'string' ||
        !ed.old_text.length ||
        typeof ed.new_text !== 'string'
      ) {
        return {
          ok: false,
          error: fail(
            'bad_request',
            `files[${i}].edits[${j}] 须包含非空字符串 old_text 与字符串 new_text`,
          ),
        };
      }
      edits.push({ old_text: ed.old_text, new_text: ed.new_text });
    }
    files.push({ path: normPath, expected: f.expected_hash, edits });
  }
  return { ok: true, files };
}

export function applySourceEdits(
  filePath: string,
  originalText: string,
  edits: readonly SourceEditOp[],
): { ok: true; text: string } | { ok: false; error: ReturnType<typeof fail> } {
  let working = originalText;
  for (let i = 0; i < edits.length; i++) {
    const { old_text, new_text } = edits[i];
    const first = working.indexOf(old_text);
    if (first < 0) {
      return {
        ok: false,
        error: fail(
          'edit_not_found',
          `文件 ${filePath} 第 ${i + 1} 条 edit 的 old_text 未找到精确匹配；请先调用 vw_composition_read({ view: "source" }) 核对当前源码片段`,
        ),
      };
    }
    const second = working.indexOf(old_text, first + 1);
    if (second >= 0) {
      return {
        ok: false,
        error: fail(
          'edit_not_found',
          `文件 ${filePath} 第 ${i + 1} 条 edit 的 old_text 命中多处（不唯一）；请补充更多前后文，或先调用 vw_composition_read({ view: "source" }) 核对当前源码片段`,
        ),
      };
    }
    working = working.slice(0, first) + new_text + working.slice(first + old_text.length);
  }
  return { ok: true, text: working };
}
