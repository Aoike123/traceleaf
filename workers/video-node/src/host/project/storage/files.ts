// 资产选择器用的列目录。画布数据本身见 project/store.ts（落盘）和 project/canvas.ts（补丁协议）。
import fs from 'node:fs';
import path from 'node:path';

const SKIP = /^(\.|node_modules$|__pycache__$)/;

/** 工作区相对路径 → 绝对路径；越出工作区或不存在就抛错 */
export function assetPath(dir: string, rel: unknown, { want }: { want?: 'file' | 'dir' } = {}) {
  const r = String(rel || '').replace(/^\/+/, '');
  const abs = path.resolve(dir, r);
  if (abs !== dir && !abs.startsWith(dir + path.sep))
    throw Object.assign(new Error(`资产不在工作区里：${rel}`), { status: 400 });
  let st;
  try {
    st = fs.statSync(abs);
  } catch {
    throw Object.assign(new Error(`资产不存在：${rel}`), { status: 404 });
  }
  const relative = path.relative(fs.realpathSync(dir), fs.realpathSync(abs));
  if (
    path.isAbsolute(relative) ||
    relative === '..' ||
    relative.startsWith('..' + path.sep) ||
    [relative, path.relative(dir, abs)].some((p) => p.split(path.sep)[0].toLowerCase() === '.vw')
  )
    throw Object.assign(new Error('资产不在可访问的作品目录'), { status: 403 });
  if (want === 'file' && !st.isFile())
    throw Object.assign(new Error(`不是文件：${rel}`), { status: 400 });
  if (want === 'dir' && !st.isDirectory())
    throw Object.assign(new Error(`不是文件夹：${rel}`), { status: 400 });
  return abs;
}
const relOf = (dir: string, abs: string) => path.relative(dir, abs).split(path.sep).join('/');

/** 列一个文件夹（给资产选择器 / 素材树用）；隐藏文件不列 */
export function listDir(dir: string, rel = '') {
  const abs = rel ? assetPath(dir, rel, { want: 'dir' }) : dir;
  const entries = fs
    .readdirSync(abs, { withFileTypes: true })
    .filter((e) => !SKIP.test(e.name))
    .map((e) => ({ name: e.name, path: relOf(dir, path.join(abs, e.name)), dir: e.isDirectory() }))
    .sort((a, b) => (a.dir === b.dir ? a.name.localeCompare(b.name, 'zh') : a.dir ? -1 : 1));
  return { path: relOf(dir, abs), entries };
}
