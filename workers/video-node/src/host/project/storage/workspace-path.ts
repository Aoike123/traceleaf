import fs from 'node:fs';
import path from 'node:path';
import { err, VW_DIR } from './store.ts';

export function workspaceFileResolver(dir: string) {
  const realRoot = fs.realpathSync(dir);

  /** 规范化相对路径；空串 = 工作区根。 */
  function norm(rel: string): string {
    if (typeof rel !== 'string') throw err(400, '路径必须是字符串');
    const raw = rel.replace(/\\/g, '/');
    if (path.isAbsolute(raw)) {
      const r = path.relative(dir, raw);
      if (r.startsWith('..') || path.isAbsolute(r)) throw err(403, `不在工作区里：${raw}`);
      return norm(r);
    }
    let n = path.posix.normalize(raw || '.');
    if (n === '..' || n.startsWith('../')) throw err(403, `越出工作区：${raw}`);
    n = n.replace(/^\.\//, '').replace(/\/+$/, '');
    if (n === '.') n = '';
    if (n.split('/')[0]?.toLowerCase() === VW_DIR)
      throw err(403, '工作台内部目录受保护，请使用工作台工具');
    return n;
  }

  /** 相对路径 → 绝对路径，并确认（解析符号链接后）仍在工作区里。目标可以还不存在：查它最近的已存在祖先。 */
  function abs(rel: string): string {
    const n = norm(rel);
    const a = path.join(dir, n);
    let probe = a;
    while (!fs.existsSync(probe)) {
      const up = path.dirname(probe);
      if (up === probe) break;
      probe = up;
    }
    const real = fs.realpathSync(probe);
    if (real !== realRoot && !real.startsWith(realRoot + path.sep))
      throw err(403, `经符号链接越出工作区：${n}`);
    if (path.relative(realRoot, real).split(path.sep)[0]?.toLowerCase() === VW_DIR)
      throw err(403, '工作台内部目录受保护，请使用工作台工具');
    return a;
  }

  return { norm, abs };
}
