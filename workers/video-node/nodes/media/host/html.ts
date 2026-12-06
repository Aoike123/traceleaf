import fs from 'node:fs';
import path from 'node:path';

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

const err = (status: number, message: string) => Object.assign(new Error(message), { status });
const withBridge = (html: string) =>
  /<head\b[^>]*>/i.test(html)
    ? html.replace(/<head\b[^>]*>/i, (m) => m + SCROLL_BRIDGE)
    : SCROLL_BRIDGE + html;

// ── html 内联 ──
const MAX_ALL = 48e6,
  MAX_HTML = 4e6,
  MAX_DEPTH = 16;
const MIME_MAP: Record<string, string> = MIME;
const isLocal = (u: string) => !!u && !/^([a-z][a-z0-9+.-]*:|\/\/|#|\{\{|\$\{)/i.test(u.trim());
const escAttr = (s: string) => s.replace(/&/g, '&amp;').replace(/"/g, '&quot;');
const decodeAttr = (s: string) =>
  s
    .replace(/&amp;/g, '&')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'");

/**
 * @param abs html 的绝对路径
 * @param roots 允许读取的根目录（工作区）
 */
export function inlineHtml(abs: string, roots: string[], textOverride?: string) {
  const realRoots = roots.map((root) => fs.realpathSync(root));
  const insideRoots = (p: string) =>
    realRoots.some((root) => {
      const rel = path.relative(root, p);
      return (
        rel !== '' && rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel)
      );
    });
  const checkedFile = (p: string) => {
    const stat = fs.lstatSync(p);
    if (stat.isSymbolicLink() || !stat.isFile() || stat.nlink !== 1) return null;
    const real = fs.realpathSync(p);
    return insideRoots(real) ? { real, stat } : null;
  };
  const entry = checkedFile(abs);
  if (!entry) throw err(403, '只允许内联工作区内无链接的普通文件');
  if (entry.stat.size > MAX_HTML) throw err(413, 'html 太大（超过 4 MB），不适合在画布上渲染');
  const source = textOverride ?? fs.readFileSync(entry.real, 'utf8');
  if (Buffer.byteLength(source) > MAX_HTML)
    throw err(413, 'html 太大（超过 4 MB），不适合在画布上渲染');
  let total = 0;
  const missing = new Set<string>(),
    skipped = new Set<string>();
  const resolve = (from: string, u: string) => {
    let clean: string;
    try {
      clean = decodeURIComponent(decodeAttr(u.trim()).split(/[?#]/)[0]);
    } catch {
      skipped.add(u);
      return null;
    }
    const p = path.resolve(path.dirname(from), clean);
    if (clean.startsWith('/') || !insideRoots(p)) {
      skipped.add(u);
      return null;
    }
    try {
      const file = checkedFile(p);
      if (!file) skipped.add(u);
      return file;
    } catch {
      missing.add(u);
      return null;
    }
  };
  type File = NonNullable<ReturnType<typeof checkedFile>>;
  const read = (file: File): Buffer | null => {
    const size = file.stat.size;
    if (size > MAX_ONE || total + size > MAX_ALL) {
      skipped.add(path.basename(file.real));
      return null;
    }
    total += size;
    return fs.readFileSync(file.real);
  };
  const rootVisited = new Set([entry.real]);
  const dependency = (from: string, u: string, visited: Set<string>, depth: number) => {
    const file = isLocal(u) ? resolve(from, u) : null;
    if (file && (visited.has(file.real) || depth >= MAX_DEPTH)) {
      skipped.add(u);
      return null;
    }
    return file;
  };
  const dataUri = (from: string, u: string, visited: Set<string>, depth: number): string | null => {
    const file = dependency(from, u, visited, depth);
    if (!file) return null;
    const ext = path.extname(file.real).toLowerCase();
    let buf = read(file);
    if (!buf) return null;
    if (ext === '.css') {
      const body = css(file.real, buf.toString('utf8'), new Set(visited).add(file.real), depth + 1);
      buf = Buffer.from(body);
    }
    return `data:${MIME_MAP[ext] || 'application/octet-stream'};base64,${buf.toString('base64')}`;
  };
  // css 里的 url(...) 与 @import 相对 css 文件本身解析
  const css = (from: string, text: string, visited: Set<string>, depth: number): string =>
    text.replace(
      /@import\s+(?:url\()?\s*(['"]?)([^'")\s;]+)\1\s*\)?([^;]*);|url\(\s*(['"]?)([^'")]+)\4\s*\)/gi,
      (match, _quote, href, media, quote, url) => {
        if (href === undefined) {
          const data = dataUri(from, url, visited, depth);
          return data ? `url(${quote}${data}${quote})` : match;
        }
        const file = dependency(from, href, visited, depth);
        if (!file) return match;
        const buf = read(file);
        if (!buf) return match;
        const body = css(
          file.real,
          buf.toString('utf8'),
          new Set(visited).add(file.real),
          depth + 1,
        );
        return `@media ${media.trim() || 'all'}{${body}}`;
      },
    );

  let html = source;
  // 先处理页内样式，避免再次按 HTML 路径解析外部样式表的内容。
  html = html.replace(
    /(<style\b[^>]*>)([\s\S]*?)(<\/style>)/gi,
    (_m, a, body, b) => a + css(entry.real, body, rootVisited, 0) + b,
  );
  html = html.replace(
    /\bstyle\s*=\s*"([^"]*url\([^"]*)"/gi,
    (_m, v) => `style="${escAttr(css(entry.real, decodeAttr(v), rootVisited, 0))}"`,
  );
  // <link rel=stylesheet href=…> → <style>
  html = html.replace(/<link\b[^>]*>/gi, (tag: string) => {
    if (!/\brel\s*=\s*["']?[^"'>]*stylesheet/i.test(tag)) {
      // 图标之类的 link：能内联就内联，不能就原样
      return tag.replace(/\bhref\s*=\s*(["'])(.*?)\1/i, (m: string, q: string, u: string) => {
        const d = dataUri(entry.real, u, rootVisited, 0);
        return d ? `href=${q}${d}${q}` : m;
      });
    }
    const href =
      tag.match(/\bhref\s*=\s*(["'])(.*?)\1/i)?.[2] || tag.match(/\bhref\s*=\s*([^\s>]+)/i)?.[1];
    const file = href && dependency(entry.real, href, rootVisited, 0);
    if (!file) return tag;
    const t = read(file);
    if (!t) return tag;
    const media = tag.match(/\bmedia\s*=\s*(["'])(.*?)\1/i)?.[2];
    const body = css(file.real, t.toString('utf8'), new Set(rootVisited).add(file.real), 1);
    return `<style${media ? ` media="${escAttr(media)}"` : ''}>${body.replace(/<\/style/gi, '<\\/style')}</style>`;
  });
  // <script src=…></script> → 内联脚本（type=module 保留）
  html = html.replace(
    /<script\b([^>]*)\bsrc\s*=\s*(["']?)([^"'\s>]+)\2([^>]*)>\s*<\/script>/gi,
    (m: string, a: string, _q: string, u: string, b: string) => {
      const p = isLocal(u) ? resolve(entry.real, u) : null;
      if (!p) return m;
      const t = read(p);
      if (!t) return m;
      const attrs = `${a} ${b}`
        .replace(
          /\s+(defer|async|integrity\s*=\s*(["']).*?\2|crossorigin(\s*=\s*(["']).*?\4)?)/gi,
          '',
        )
        .trim();
      return `<script${attrs ? ' ' + attrs : ''}>${t.toString('utf8').replace(/<\/script/gi, '<\\/script')}</script>`;
    },
  );
  // 媒体：src / poster / srcset（取每一项的地址）
  html = html.replace(
    /\b(src|poster|data-src)\s*=\s*(["'])(.*?)\2/gi,
    (m: string, k: string, q: string, u: string) => {
      const d = dataUri(entry.real, u, rootVisited, 0);
      return d ? `${k}=${q}${d}${q}` : m;
    },
  );
  html = html.replace(
    /\bsrcset\s*=\s*(["'])(.*?)\1/gi,
    (_m: string, q: string, v: string) =>
      `srcset=${q}${v
        .split(',')
        .map((part: string) => {
          const [u, ...rest] = part.trim().split(/\s+/);
          const d = dataUri(entry.real, u, rootVisited, 0);
          return [d || u, ...rest].join(' ');
        })
        .join(', ')}${q}`,
  );
  // 页内锚点链接照常跳；外链在 sandbox 里点了不会离开画布（没给 allow-popups / allow-top-navigation）
  return {
    html: withBridge(html),
    mtime: Math.round(entry.stat.mtimeMs),
    missing: [...missing].slice(0, 20),
    skipped: [...skipped].slice(0, 20),
  };
}
