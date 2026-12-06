// 文档节点（md / html）的 Host 半边：
// - saveText：画布上直接改 md，整篇写回工作区文件（md 是普通节点，不拆段）
import fs from 'node:fs';
import path from 'node:path';
import { atomicWrite } from './store.ts';
import type { NodeTypeDef } from '../../shared/nodetypes.ts';

const err = (status: number, msg: string) => Object.assign(new Error(msg), { status });
const mtimeOf = (abs: string) => Math.round(fs.statSync(abs).mtimeMs);

/**
 * 写回文本。
 * @param {{ abs: string, text: string, base?: number, editable: boolean }} o
 *   editable = 这个文件的节点类型允许在画布上改（节点包里 editable 的 markdown / text 视图）
 *   base = 客户端开始编辑时看到的 mtime；文件之后被别人改过就拒绝（409），不覆盖 agent 的改动。
 * @returns {{ mtime: number }}
 */
export function saveText({
  abs,
  text,
  base,
  editable,
}: {
  abs: string;
  text: unknown;
  base?: unknown;
  editable: boolean;
}) {
  if (!editable) throw err(400, '这种节点类型不允许在画布上编辑（节点定义里的 editable）');
  if (typeof text !== 'string') throw err(400, '缺少 text');
  const checkBase = () => {
    if (base != null && mtimeOf(abs) !== Math.round(Number(base)))
      throw err(
        409,
        '文件在你编辑期间已被更新（可能是协作助手所做修改），请先复制你的改动，刷新后再保存',
      );
  };
  checkBase();
  const old = fs.readFileSync(abs, 'utf8');
  const eol = old.includes('\r\n') ? '\r\n' : '\n';
  const next = text.replace(/\r?\n/g, eol);
  atomicWrite(abs, next, checkBase);
  return { mtime: mtimeOf(abs) };
}

// ── 滚动桥：画布在节点「选中」时把滚轮转发进 iframe，并靠它回报的位置判断滚到头没有──
export const SCROLL_BRIDGE =
  '<script>(function(){var se=function(){return document.scrollingElement||document.documentElement};' +
  'var rep=function(){var s=se();parent.postMessage({vwScrollState:{y:s.scrollTop,max:s.scrollHeight-s.clientHeight,x:s.scrollLeft,maxX:s.scrollWidth-s.clientWidth}},"*")};' +
  'addEventListener("message",function(e){var d=e.data;if(d&&d.vwScroll){se().scrollBy({left:d.vwScroll[0],top:d.vwScroll[1],behavior:"instant"});rep()}});' +
  'addEventListener("scroll",rep,{passive:true});addEventListener("load",rep);addEventListener("resize",rep);setTimeout(rep,300)})();</script>';
export const MIME: Record<string, string> = {
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.svg': 'image/svg+xml',
  '.avif': 'image/avif',
  '.ico': 'image/x-icon',
  '.mp4': 'video/mp4',
  '.webm': 'video/webm',
  '.mov': 'video/quicktime',
  '.mp3': 'audio/mpeg',
  '.wav': 'audio/wav',
  '.ogg': 'audio/ogg',
  '.m4a': 'audio/mp4',
  '.flac': 'audio/flac',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.css': 'text/css',
  '.js': 'text/javascript',
  '.mjs': 'text/javascript',
  '.json': 'application/json',
  '.html': 'text/html',
  '.htm': 'text/html',
};
export const MAX_ONE = 16e6;
// ── 脚本节点（view = script）──
// 节点包里的渲染脚本和文件内容拼成一份 srcdoc，客户端放进和 html 节点一样的沙箱 iframe。
// 脚本里能用的全局变量：
//   vw.asset   文件的工作区相对路径      vw.text     文件文本（input = text）
//   vw.dataUrl 文件的 data: URL（input = dataUrl）  vw.options 节点定义里的 options
//   vw.node    节点（id / label / w / h）    vw.type    类型 id
// 页面缺省带一份跟随明暗的基础样式（system-ui、13px、透明底），节点定义里的 style 接在后面。
const BASE_CSS =
  ':root{color-scheme:light dark}html,body{margin:0}body{font:13px/1.5 system-ui,-apple-system,"PingFang SC","Microsoft YaHei",sans-serif;color:CanvasText;background:Canvas;padding:10px;box-sizing:border-box}';
const safeJson = (v: unknown) =>
  JSON.stringify(v)
    .replace(/</g, '\\u003c')
    .replace(/\u2028/g, '\\u2028')
    .replace(/\u2029/g, '\\u2029');
export function nodeView({
  abs,
  rel,
  type,
  scriptPath,
  stylePath,
  node,
  text,
}: {
  abs: string;
  rel: string;
  type: NodeTypeDef;
  scriptPath: string | null;
  stylePath?: string | null;
  node?: { id: string; label?: string; w?: number; h?: number } | null;
  text?: unknown;
}) {
  if (!scriptPath) throw err(404, `节点类型 ${type.id} 的脚本读不到：${type.script}`);
  let script: string;
  try {
    script = fs.readFileSync(scriptPath, 'utf8');
  } catch {
    throw err(404, `节点类型 ${type.id} 的脚本读不到：${type.script}`);
  }
  let style = '';
  if (stylePath) {
    try {
      style = fs.readFileSync(stylePath, 'utf8');
    } catch {
      /* 样式可选 */
    }
  }
  const vw: {
    asset: string;
    type: string;
    options: unknown;
    node: unknown;
    text?: string;
    dataUrl?: string;
  } = { asset: rel, type: type.id, options: type.options || {}, node: node || null };
  const size = fs.statSync(abs).size;
  if (type.input === 'text') {
    if (text != null)
      vw.text = String(text); // 检查器里的草稿：不读盘，实时预览
    else {
      if (size > 2e6)
        throw err(
          413,
          '文件太大（超过 2 MB），脚本节点按文本读不了；节点定义里改 input: "dataUrl"',
        );
      vw.text = fs.readFileSync(abs, 'utf8');
    }
  } else if (type.input === 'dataUrl') {
    if (size > MAX_ONE) throw err(413, '文件太大（超过 16 MB），不适合交给脚本节点');
    vw.dataUrl = `data:${MIME[path.extname(abs).toLowerCase()] || 'application/octet-stream'};base64,${fs.readFileSync(abs).toString('base64')}`;
  }
  const html =
    `<!doctype html><html><head><meta charset="utf-8">${SCROLL_BRIDGE}<style>${BASE_CSS}</style>${style ? `<style>${style.replace(/<\/style/gi, '<\\/style')}</style>` : ''}` +
    `<script>window.vw=${safeJson(vw)};window.addEventListener('error',function(e){var p=document.createElement('pre');p.style.cssText='color:#d33;white-space:pre-wrap;font:12px ui-monospace,monospace';p.textContent='节点脚本出错：'+(e.message||e.error);document.body.appendChild(p);});</script>` +
    `</head><body><script>${script.replace(/<\/script/gi, '<\\/script')}</script></body></html>`;
  return {
    html,
    mtime: Math.max(
      Math.round(fs.statSync(abs).mtimeMs),
      Math.round(fs.statSync(scriptPath).mtimeMs),
    ),
  };
}
