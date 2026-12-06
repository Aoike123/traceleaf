import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { NativeCompositionBundle } from '../../shared/bundle.ts';
// srcdoc 必须由 sandbox="allow-scripts" 承载。独立 HTTP 展示时另发 CSP sandbox 响应头。
export const COMPOSITION_CSP =
  "default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; connect-src 'none'; worker-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'";

const BROWSER_JS_PATH = fileURLToPath(new URL('../browser.js', import.meta.url));
let cachedBrowser: {
  mtimeMs: number;
  size: number;
  script: string;
  sandboxHtml: string;
  etag: string;
} | null = null;

function readBrowserScript() {
  const st = fs.statSync(BROWSER_JS_PATH);
  if (cachedBrowser && cachedBrowser.mtimeMs === st.mtimeMs && cachedBrowser.size === st.size) {
    return cachedBrowser;
  }
  const script = fs.readFileSync(BROWSER_JS_PATH, 'utf8');
  const cleanErrSnippet =
    '(function(v){var s=String(v||"").replace(/\\r?\\n\\s*at\\s+[\\s\\S]*/g,"").replace(/\\s+at\\s+(?:[^\\s()]*\\([^)]*\\)|[^\\s]+(?::\\d+){1,2})/g,"").replace(/^(?:\\s*(?:[A-Za-z]*Error|错误)\\s*[:：]\\s*)+/i,"").trim();return s||"动态画面渲染失败";})';
  const sandboxHtml =
    '<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="dark"><meta http-equiv="Content-Security-Policy" content="' +
    COMPOSITION_CSP +
    '"><style>html,body{margin:0;width:100%;height:100%;color-scheme:dark;background:#07080A;overflow:hidden}#root{position:relative;width:100%;height:100%;background:#07080A}</style></head><body><div id="root"></div><script>' +
    'window.addEventListener("error",function(e){if(window.__vwShellHandledErrors)return;try{var ch=window.__vwSandboxChannel;window.parent.postMessage({kind:"composition-error",channel:ch,message:' +
    cleanErrSnippet +
    '(e&&e.message)},"*");}catch(_){}});' +
    'window.addEventListener("unhandledrejection",function(e){if(window.__vwShellHandledErrors)return;try{var ch=window.__vwSandboxChannel;var r=e&&e.reason;window.parent.postMessage({kind:"composition-error",channel:ch,message:' +
    cleanErrSnippet +
    '(r&&r.message?r.message:r)},"*");}catch(_){}});' +
    script.replace(/<\/script/gi, '<\\/script') +
    '\nVWCompositionRuntime.mountShell();</script></body></html>';
  const etag = '"' + createHash('sha256').update(sandboxHtml).digest('hex').slice(0, 24) + '"';
  cachedBrowser = { mtimeMs: st.mtimeMs, size: st.size, script, sandboxHtml, etag };
  return cachedBrowser;
}

export function compositionSandboxShell(): { html: string; etag: string } {
  const { sandboxHtml, etag } = readBrowserScript();
  return { html: sandboxHtml, etag };
}

export function compositionSandboxHtml(): string {
  return compositionSandboxShell().html;
}

export function compositionPreviewHtml(bundle: NativeCompositionBundle) {
  const { script } = readBrowserScript();
  const safe = (s: string) =>
    s
      .replace(/</g, '\\u003c')
      .replace(/\u2028/g, '\\u2028')
      .replace(/\u2029/g, '\\u2029');
  return (
    '<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="' +
    COMPOSITION_CSP +
    '"><style>html,body{margin:0;background:transparent;overflow:hidden}#root{position:relative}</style></head><body><div id="root"></div><script>window.addEventListener("error",e=>{window.__compositionResult={error:e.message}});window.addEventListener("unhandledrejection",e=>{window.__compositionResult={error:String(e.reason)}});' +
    script.replace(/<\/script/gi, '<\\/script') +
    '\nVWCompositionRuntime.mount(JSON.parse(' +
    JSON.stringify(safe(JSON.stringify(bundle))) +
    '));</script></body></html>'
  );
}
