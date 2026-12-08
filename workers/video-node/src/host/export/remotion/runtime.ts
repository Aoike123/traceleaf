// Remotion 运行时（公共设施）：打包（按源码 hash 缓存）、Chrome、GPU 选项、版本指纹。
// 整片导出用核心的 entry.tsx；节点包经 vw.remotion.bundle(自己的入口, 源码清单) 打自己的合成。
// 渲染缓存键要用到这里的值：源码、Remotion 版本、Chrome、GL 路径都影响像素。
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export interface ChromiumOptions {
  gl?: 'angle' | 'angle-egl' | 'egl' | 'swiftshader' | 'swangle' | 'vulkan' | 'desktop' | null;
  ignoreCertificateErrors?: boolean;
  enableMultiProcessOnLinux?: boolean;
  disableWebSecurity?: boolean;
  allowFileAccessFromFiles?: boolean;
  hostResolverRules?: string;
}

export interface ChromiumSandboxPolicy {
  sandboxEnabled: boolean;
  fallbackLogged: boolean;
  fallbackReason?: string;
}

export interface BlockedOutboundAttempt {
  method: string;
  target: string;
  reason: string;
}

export interface LoopbackIsolationProxy {
  proxyUrl: string;
  port: number;
  blockedAttempts: BlockedOutboundAttempt[];
  close: () => Promise<void>;
}

export interface IsolatedBrowserInstance {
  newPage: (...args: any[]) => Promise<any>;
  pages: () => Promise<any[]>;
  close: (opts: { silent: boolean }) => Promise<void>;
  connection?: {
    send: (method: string, params?: Record<string, unknown>) => Promise<any>;
  };
}

export interface IsolatedBrowserLaunchResult {
  browser: IsolatedBrowserInstance;
  executablePath: string;
  spawnArgs: string[];
  userDataDir: string;
  sandboxPolicy: ChromiumSandboxPolicy;
  close: () => Promise<void>;
}

interface RemotionBundlerModule {
  bundle: (options: {
    entryPoint: string;
    onProgress?: (progress: number) => void;
    enableCaching?: boolean;
  }) => Promise<string>;
}

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ENTRY = path.join(HERE, 'entry.tsx');
const BUNDLE = path.resolve(HERE, '../../../../dist/bundle');
const STAGED_BUNDLE = path.resolve(HERE, '../../../../bundle/dist/bundle');

function defaultEntry(): string {
  return (
    process.env.VW_REMOTION_BUNDLE?.trim() ||
    [BUNDLE, STAGED_BUNDLE].find((p) => fs.existsSync(p)) ||
    ENTRY
  );
}
const bundles = new Map<string, Promise<string>>(); // 入口 + 源码 hash → Promise<serveUrl>

const read = (f: string): string => fs.readFileSync(f, 'utf8');

// 发布物是可直接传给 renderer 的静态目录；开发入口继续按源码编译。
function bundleFiles(dir: string): string[] {
  for (const name of ['index.html', 'bundle.js', 'vw-bundle.json']) {
    if (!fs.statSync(path.join(dir, name), { throwIfNoEntry: false })?.isFile()) {
      throw new Error(`Remotion 预构建产物不完整：${path.join(dir, name)}；请重新构建并安装插件。`);
    }
  }
  const meta = JSON.parse(read(path.join(dir, 'vw-bundle.json'))) as { format?: number };
  if (meta.format !== 1) throw new Error(`不支持的 Remotion 预构建格式：${dir}`);
  const walk = (root: string): string[] =>
    fs
      .readdirSync(root, { withFileTypes: true })
      .sort((a, b) => a.name.localeCompare(b.name))
      .flatMap((e) => {
        const file = path.join(root, e.name);
        if (e.isSymbolicLink()) throw new Error(`Remotion 发布产物不能包含符号链接：${file}`);
        return e.isDirectory() ? walk(file) : [file];
      });
  return walk(dir);
}

/** 源码或预构建目录的内容 hash；发布目录移动不影响缓存，内容变化会使缓存失效。 */
export function sourceHash(files: string[] = [defaultEntry()]): string {
  const hash = crypto.createHash('sha256');
  for (const f of files) {
    const directory = fs.statSync(f).isDirectory();
    for (const file of directory ? bundleFiles(f) : [f]) {
      hash.update(directory ? path.relative(f, file).split(path.sep).join('/') : path.basename(f));
      hash.update('\0');
      hash.update(fs.readFileSync(file));
      hash.update('\0');
    }
  }
  return hash.digest('hex');
}

/** 打包一个 Remotion 入口；sources = 进 hash 的源码（缺省只有入口本身）。 */
export function getBundle(
  entry: string = defaultEntry(),
  sources: string[] = [entry],
): Promise<string> {
  const entryPoint = path.resolve(entry);
  const entryStat = fs.lstatSync(entryPoint, { throwIfNoEntry: false });
  if (entryStat?.isSymbolicLink()) {
    throw new Error(`Remotion 入口/产物目录不能是符号链接：${entryPoint}`);
  }
  if (entryStat?.isDirectory()) {
    bundleFiles(entryPoint);
    return Promise.resolve(entryPoint);
  }
  if (!entryStat?.isFile())
    throw new Error(`Remotion 入口缺失：${entryPoint}；请重新构建并安装插件。`);
  const key = `${entryPoint}\0${sourceHash(sources)}`;
  let p = bundles.get(key);
  if (!p) {
    p = (async () => {
      const bundlerPkg = '@remotion/bundler';
      let mod: Partial<RemotionBundlerModule>;
      try {
        mod = (await import(bundlerPkg)) as Partial<RemotionBundlerModule>;
      } catch (cause) {
        throw new Error(
          `Remotion bundler package "@remotion/bundler" is not installed: ${
            cause instanceof Error ? cause.message : String(cause)
          }`,
        );
      }
      if (typeof mod.bundle !== 'function') {
        throw new Error(
          'Remotion bundler package "@remotion/bundler" did not export a valid bundle() function.',
        );
      }
      return mod.bundle({
        entryPoint,
        enableCaching: false,
        onProgress: () => {},
      });
    })();
    p.catch(() => {
      bundles.delete(key);
    });
    bundles.set(key, p);
    // 只留最近的几份，避免开发时源码频繁变动把旧 bundle 全留在内存里
    if (bundles.size > 4) {
      const oldestKey = bundles.keys().next().value;
      if (oldestKey !== undefined) bundles.delete(oldestKey);
    }
  }
  return p;
}

/** Probe modules from the worker's own location, using the same entry as rendering. */
export async function runtimeDiagnostics(): Promise<string[]> {
  const diagnostics: string[] = [];
  const entry = path.resolve(defaultEntry());
  const source = fs.lstatSync(entry, { throwIfNoEntry: false });
  try {
    if (source?.isDirectory()) bundleFiles(entry);
    else if (!source?.isFile()) throw new Error(`Missing Remotion entry or bundle: ${entry}`);
  } catch (error) {
    diagnostics.push(String(error));
  }
  const packages: Record<string, string[]> = {
    '@remotion/renderer': ['selectComposition', 'renderMedia'],
  };
  if (!source?.isDirectory()) {
    Object.assign(packages, {
      '@remotion/bundler': ['bundle'],
      remotion: ['registerRoot'],
      react: ['createElement'],
      'react-dom': ['createPortal'],
    });
  }
  for (const [pkg, required] of Object.entries(packages)) {
    try {
      const module = await import(pkg);
      for (const name of required) {
        if (typeof module[name] !== 'function') throw new Error(`missing export ${name}`);
      }
      if (pkg === '@remotion/renderer' && module.RenderInternals?.callFf) {
        // Use the pinned renderer's own platform binary resolution and DLL path.
        await module.RenderInternals.callFf({
          bin: 'ffmpeg',
          args: ['-version'],
          binariesDirectory: null,
          indent: false,
          logLevel: 'error',
          options: { timeout: 3000, windowsHide: true },
        });
      }
    } catch (error) {
      diagnostics.push(`${pkg}: ${String(error)}`);
    }
  }
  return diagnostics;
}

export function chromeExecutable(): string | undefined {
  const explicit = process.env.VW_CHROME?.trim();
  if (explicit && fs.existsSync(explicit)) return explicit;
  const candidates =
    process.platform === 'win32'
      ? [
          path.join(process.env['PROGRAMFILES'] || 'C:\\Program Files', 'Google\\Chrome\\Application\\chrome.exe'),
          path.join(
            process.env['PROGRAMFILES(X86)'] || 'C:\\Program Files (x86)',
            'Google\\Chrome\\Application\\chrome.exe',
          ),
          path.join(
            process.env['PROGRAMFILES(X86)'] || 'C:\\Program Files (x86)',
            'Microsoft\\Edge\\Application\\msedge.exe',
          ),
          path.join(process.env['PROGRAMFILES'] || 'C:\\Program Files', 'Microsoft\\Edge\\Application\\msedge.exe'),
        ]
      : process.platform === 'darwin'
        ? [
            '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
            '/Applications/Chromium.app/Contents/MacOS/Chromium',
            '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
          ]
        : [
            '/usr/bin/google-chrome',
            '/usr/bin/google-chrome-stable',
            '/usr/bin/chromium',
            '/usr/bin/chromium-browser',
            '/usr/bin/microsoft-edge',
          ];
  return candidates.find((p) => fs.existsSync(p)) || undefined;
}

const LOOPBACK_ONLY_HOST_RULES =
  'MAP * ~NOTFOUND , EXCLUDE 127.0.0.1 , EXCLUDE localhost , EXCLUDE [::1]';

const FORBIDDEN_CHROMIUM_FLAG_PREFIXES = [
  '--no-sandbox',
  '--disable-setuid-sandbox',
  '--no-zygote',
  '--disable-web-security',
  '--allow-file-access-from-files',
  '--allow-running-insecure-content',
  '--ignore-certificate-errors',
  '--host-resolver-rules',
  '--no-proxy-server',
  '--proxy-server',
  '--proxy-bypass-list',
];

const FORBIDDEN_DISABLE_FEATURES = new Set([
  'LocalNetworkAccessChecks',
  'BlockInsecurePrivateNetworkRequests',
  'PrivateNetworkAccessSendPreflights',
  'PrivateNetworkAccessRespectPreflightResults',
]);

function isLoopbackHost(hostname: string): boolean {
  const clean = hostname.trim().replace(/^\[|\]$/g, '').toLowerCase();
  return clean === '127.0.0.1' || clean === 'localhost' || clean === '::1';
}

export function resolveChromiumSandboxPolicy(): ChromiumSandboxPolicy {
  if (process.env.VW_CHROMIUM_SANDBOX_FALLBACK === '1') {
    const reason = 'VW_CHROMIUM_SANDBOX_FALLBACK=1 host fallback enabled';
    console.warn(`[meridian-video-node] host_sandbox_fallback: ${reason}`);
    return {
      sandboxEnabled: false,
      fallbackLogged: true,
      fallbackReason: reason,
    };
  }
  return {
    sandboxEnabled: true,
    fallbackLogged: false,
  };
}

export function buildHostResolverRules(allowedOriginUrl?: string): string {
  if (allowedOriginUrl) {
    const parsed = assertLoopbackServeUrl(allowedOriginUrl);
    if (parsed) {
      return `MAP * ~NOTFOUND , EXCLUDE ${parsed.hostname} , EXCLUDE 127.0.0.1 , EXCLUDE localhost , EXCLUDE [::1]`;
    }
  }
  return LOOPBACK_ONLY_HOST_RULES;
}

function cleanDisableFeaturesFlag(flag: string): string | null {
  const prefix = '--disable-features=';
  if (!flag.toLowerCase().startsWith(prefix)) return flag;
  const rawList = flag.slice(prefix.length).split(',');
  const kept = rawList.filter((item) => item && !FORBIDDEN_DISABLE_FEATURES.has(item.trim()));
  return kept.length > 0 ? `${prefix}${kept.join(',')}` : null;
}

/**
 * Strips insecure Chromium launch flags (`--no-sandbox`, `--disable-web-security`,
 * `--no-proxy-server`, etc.) and enforces loopback-only host resolution + controlled
 * proxy routing bound to the host's isolation proxy.
 */
export function sanitizeChromiumArgs(
  rawArgs: readonly string[] = [],
  allowedOriginUrl?: string,
  proxyUrl?: string,
  sandboxPolicy: ChromiumSandboxPolicy = resolveChromiumSandboxPolicy(),
): string[] {
  const filtered: string[] = [];
  for (const rawFlag of rawArgs) {
    const flag = rawFlag.trim();
    if (!flag) continue;
    const normalized = flag.toLowerCase();
    if (FORBIDDEN_CHROMIUM_FLAG_PREFIXES.some((prefix) => normalized.startsWith(prefix))) {
      continue;
    }
    const cleanedFeatures = cleanDisableFeaturesFlag(flag);
    if (cleanedFeatures === null) continue;
    filtered.push(cleanedFeatures);
  }
  if (!sandboxPolicy.sandboxEnabled) {
    filtered.push('--no-sandbox', '--disable-setuid-sandbox');
  }
  filtered.push(`--host-resolver-rules=${buildHostResolverRules(allowedOriginUrl)}`);
  if (proxyUrl) {
    assertLoopbackServeUrl(proxyUrl);
    filtered.push(`--proxy-server=${proxyUrl}`, '--proxy-bypass-list=127.0.0.1;localhost;[::1]');
  }
  return filtered;
}

function parseProxyTargetHost(rawTarget: string): string {
  const trimmed = rawTarget.trim();
  if (!trimmed) return '';
  if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
    try {
      return new URL(trimmed).hostname;
    } catch {
      return '';
    }
  }
  if (trimmed.startsWith('[')) {
    const end = trimmed.indexOf(']');
    return end >= 0 ? trimmed.slice(1, end) : trimmed;
  }
  const colonIdx = trimmed.lastIndexOf(':');
  return colonIdx > 0 ? trimmed.slice(0, colonIdx) : trimmed;
}

/**
 * Starts an ephemeral loopback-only HTTP/CONNECT proxy that rejects all non-loopback
 * outbound network traffic with HTTP 403 without opening any remote socket.
 */
export async function startLoopbackIsolationProxy(
  allowedOriginUrl?: string,
): Promise<LoopbackIsolationProxy> {
  const allowedOrigin = allowedOriginUrl ? assertLoopbackServeUrl(allowedOriginUrl) : null;
  const blockedAttempts: BlockedOutboundAttempt[] = [];

  const server = http.createServer((req, res) => {
    const target = req.url ?? '';
    const hostHeader = req.headers.host ?? '';
    const host = parseProxyTargetHost(target.startsWith('http') ? target : hostHeader);
    const allowed =
      Boolean(host) &&
      isLoopbackHost(host) &&
      (!allowedOrigin || isLoopbackHost(allowedOrigin.hostname));
    if (!allowed) {
      blockedAttempts.push({
        method: req.method ?? 'GET',
        target: target || hostHeader,
        reason: 'non-loopback outbound HTTP blocked',
      });
    } else {
      blockedAttempts.push({
        method: req.method ?? 'GET',
        target: target || hostHeader,
        reason: 'proxied loopback traffic denied (direct loopback bypass expected)',
      });
    }
    res.writeHead(403, {
      'Content-Type': 'text/plain',
      'X-Meridian-Outbound-Blocked': '1',
      Connection: 'close',
    });
    res.end('Outbound network access blocked by Meridian export sandbox');
  });

  server.on('connect', (req, socket) => {
    const target = req.url ?? '';
    blockedAttempts.push({
      method: 'CONNECT',
      target,
      reason: 'outbound CONNECT tunnel blocked',
    });
    socket.write(
      'HTTP/1.1 403 Forbidden\r\nX-Meridian-Outbound-Blocked: 1\r\nConnection: close\r\n\r\n',
    );
    socket.destroy();
  });

  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      server.off('error', reject);
      resolve();
    });
  });

  const addr = server.address();
  if (!addr || typeof addr === 'string') {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    throw new Error('failed to bind loopback isolation proxy');
  }
  const proxyUrl = `http://127.0.0.1:${addr.port}`;

  return {
    proxyUrl,
    port: addr.port,
    blockedAttempts,
    close: () =>
      new Promise<void>((resolve) => {
        server.close(() => resolve());
      }),
  };
}

function glArgsFor(gl: ChromiumOptions['gl']): string[] {
  if (gl === null) return [];
  if (gl === 'swangle') return ['--use-gl=angle', '--use-angle=swiftshader'];
  if (gl === 'angle-egl') return ['--use-gl=angle', '--use-angle=gl-egl'];
  if (gl === 'vulkan') {
    return [
      '--use-angle=vulkan',
      '--use-vulkan=native',
      '--disable-vulkan-fallback-to-gl-for-testing',
      '--disable-vulkan-surface',
      '--ignore-gpu-blocklist',
      '--enable-gpu',
    ];
  }
  if (!gl) return ['--use-gl=angle', '--use-angle=gl-egl'];
  return [`--use-gl=${gl}`];
}

export function buildIsolatedChromiumArgs(opts: {
  gl?: ChromiumOptions['gl'];
  allowedOriginUrl?: string;
  proxyUrl?: string;
  userDataDir: string;
  headlessMode?: 'new' | 'old';
  sandboxPolicy?: ChromiumSandboxPolicy;
  extraArgs?: readonly string[];
}): string[] {
  const sandboxPolicy = opts.sandboxPolicy ?? resolveChromiumSandboxPolicy();
  const baseArgs = [
    'about:blank',
    '--allow-pre-commit-input',
    '--disable-background-networking',
    '--enable-features=NetworkService,NetworkServiceInProcess,CanvasDrawElement',
    '--disable-background-timer-throttling',
    '--disable-backgrounding-occluded-windows',
    '--disable-breakpad',
    '--disable-client-side-phishing-detection',
    '--disable-component-extensions-with-background-pages',
    '--disable-default-apps',
    '--disable-dev-shm-usage',
    '--disable-hang-monitor',
    '--disable-extensions',
    '--disable-ipc-flooding-protection',
    '--disable-popup-blocking',
    '--disable-prompt-on-repost',
    '--disable-renderer-backgrounding',
    '--disable-sync',
    '--force-color-profile=srgb',
    '--metrics-recording-only',
    '--mute-audio',
    '--no-first-run',
    '--enable-automation',
    '--password-store=basic',
    '--use-mock-keychain',
    opts.headlessMode === 'old' ? '--headless=old' : '--headless=new',
    ...glArgsFor(opts.gl),
    '--disable-background-media-suspend',
    '--disable-component-update',
    '--disable-domain-reliability',
    '--disable-features=Translate,BackForwardCache,AvoidUnnecessaryBeforeUnloadCheckSync,IntensiveWakeUpThrottling',
    '--disable-print-preview',
    '--hide-scrollbars',
    '--no-default-browser-check',
    '--no-pings',
    '--remote-debugging-port=0',
    `--user-data-dir=${opts.userDataDir}`,
    ...(opts.extraArgs ?? []),
  ];
  return sanitizeChromiumArgs(baseArgs, opts.allowedOriginUrl, opts.proxyUrl, sandboxPolicy);
}

/**
 * On POSIX, creates a host-owned executable wrapper script for `browserExecutable`
 * that strips insecure flags injected by Remotion and enforces proxy/host rules even
 * if `internalOpenBrowser` is invoked directly.
 */
export function createChromiumLauncherWrapper(opts: {
  targetExecutable: string;
  allowedOriginUrl?: string;
  proxyUrl?: string;
  scratchDir: string;
  sandboxPolicy?: ChromiumSandboxPolicy;
}): string | undefined {
  if (process.platform === 'win32') {
    return undefined;
  }
  const sandboxPolicy = opts.sandboxPolicy ?? resolveChromiumSandboxPolicy();
  const wrapperPath = path.join(opts.scratchDir, 'chromium-sandbox-wrapper.mjs');
  const script = `#!/usr/bin/env node
import { spawnSync } from 'node:child_process';
const rawArgs = process.argv.slice(2);
const forbidden = ${JSON.stringify(FORBIDDEN_CHROMIUM_FLAG_PREFIXES)};
const forbiddenFeatures = new Set(${JSON.stringify(Array.from(FORBIDDEN_DISABLE_FEATURES))});
const filtered = [];
for (const raw of rawArgs) {
  const flag = String(raw).trim();
  if (!flag) continue;
  const lower = flag.toLowerCase();
  if (forbidden.some((p) => lower.startsWith(p))) continue;
  if (lower.startsWith('--disable-features=')) {
    const kept = flag.slice('--disable-features='.length).split(',').filter((f) => f && !forbiddenFeatures.has(f.trim()));
    if (kept.length) filtered.push('--disable-features=' + kept.join(','));
    continue;
  }
  filtered.push(flag);
}
if (${sandboxPolicy.sandboxEnabled ? 'false' : 'true'}) {
  filtered.push('--no-sandbox', '--disable-setuid-sandbox');
}
filtered.push(${JSON.stringify(`--host-resolver-rules=${buildHostResolverRules(opts.allowedOriginUrl)}`)});
${opts.proxyUrl ? `filtered.push(${JSON.stringify(`--proxy-server=${opts.proxyUrl}`)}, '--proxy-bypass-list=127.0.0.1;localhost;[::1]');` : ''}
const res = spawnSync(${JSON.stringify(opts.targetExecutable)}, filtered, { stdio: 'inherit' });
process.exit(res.status ?? 1);
`;
  fs.writeFileSync(wrapperPath, script, { mode: 0o700 });
  return wrapperPath;
}

export async function launchIsolatedBrowser(opts: {
  rendererModule: {
    RenderInternals?: {
      HeadlessBrowser?: {
        create: (args: {
          defaultViewport: { width: number; height: number; deviceScaleFactor: number };
          timeout: number;
          userDataDir: string;
          args: string[];
          executablePath: string;
          logLevel: string;
          indent: boolean;
        }) => Promise<IsolatedBrowserInstance>;
      };
      internalEnsureBrowser?: (opts: {
        browserExecutable: string | null;
        logLevel: string;
        indent: boolean;
        onBrowserDownload: () => { onProgress: () => void; version: null };
        chromeMode: string;
      }) => Promise<{ path?: string }>;
    };
  };
  chromiumOptions?: ChromiumOptions;
  browserExecutable?: string;
  allowedOriginUrl?: string;
  proxyUrl?: string;
  timeoutMs?: number;
  width?: number;
  height?: number;
}): Promise<IsolatedBrowserLaunchResult> {
  const internals = opts.rendererModule.RenderInternals;
  if (!internals?.HeadlessBrowser?.create) {
    throw new Error('@remotion/renderer RenderInternals.HeadlessBrowser.create is unavailable');
  }
  let executablePath = opts.browserExecutable ?? chromeExecutable();
  let headlessMode: 'new' | 'old' = 'new';
  if (!executablePath && internals.internalEnsureBrowser) {
    const ensured = await internals.internalEnsureBrowser({
      browserExecutable: null,
      logLevel: 'error',
      indent: false,
      onBrowserDownload: () => ({ onProgress: () => {}, version: null }),
      chromeMode: 'headless-shell',
    });
    executablePath = ensured?.path;
    headlessMode = 'old';
  }
  if (!executablePath) {
    throw new Error('No Chromium executable available for isolated Remotion launch');
  }

  const sandboxPolicy = resolveChromiumSandboxPolicy();
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-chrome-profile-'));
  const spawnArgs = buildIsolatedChromiumArgs({
    gl: opts.chromiumOptions?.gl,
    allowedOriginUrl: opts.allowedOriginUrl,
    proxyUrl: opts.proxyUrl,
    userDataDir,
    headlessMode,
    sandboxPolicy,
  });

  try {
    const browser = await internals.HeadlessBrowser.create({
      defaultViewport: {
        width: opts.width ?? 1280,
        height: opts.height ?? 720,
        deviceScaleFactor: 1,
      },
      timeout: opts.timeoutMs ?? 25000,
      userDataDir,
      args: spawnArgs,
      executablePath,
      logLevel: 'error',
      indent: false,
    });
    const pages = await browser.pages();
    await pages[0]?.close().catch(() => {});

    return {
      browser,
      executablePath,
      spawnArgs,
      userDataDir,
      sandboxPolicy,
      close: async () => {
        await browser.close({ silent: true }).catch(() => {});
        fs.rmSync(userDataDir, { recursive: true, force: true });
      },
    };
  } catch (err) {
    fs.rmSync(userDataDir, { recursive: true, force: true });
    throw err;
  }
}

/**
 * Validates that a renderer `serveUrl` is either a verified non-symlink local bundle directory
 * or a loopback HTTP URL (`127.0.0.1`, `localhost`, `[::1]`) — rejecting remote origins and `file://`.
 */
export function assertLoopbackServeUrl(serveUrl: string): URL | null {
  const trimmed = serveUrl.trim();
  if (!trimmed) {
    throw new Error('serveUrl must not be empty');
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(trimmed) && !/^[a-zA-Z]:[\\/]/.test(trimmed)) {
    let parsed: URL;
    try {
      parsed = new URL(trimmed);
    } catch {
      throw new Error(`invalid serveUrl: ${trimmed}`);
    }
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      throw new Error(`disallowed serveUrl protocol "${parsed.protocol}" (expected http loopback)`);
    }
    if (!isLoopbackHost(parsed.hostname)) {
      throw new Error(`disallowed non-loopback serveUrl host "${parsed.hostname}"`);
    }
    return parsed;
  }
  const stat = fs.lstatSync(trimmed, { throwIfNoEntry: false });
  if (!stat || stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new Error(`serveUrl bundle directory is missing or unsafe: ${trimmed}`);
  }
  return null;
}

/**
 * Checks whether `candidateDir` matches a host-trusted prebuilt Remotion bundle location
 * (not an arbitrary workspace folder).
 */
export function isHostTrustedBundleDir(candidateDir: string): boolean {
  const resolved = path.resolve(candidateDir);
  const trusted = [
    process.env.VW_REMOTION_BUNDLE?.trim(),
    BUNDLE,
    STAGED_BUNDLE,
  ].filter((p): p is string => Boolean(p));
  return trusted.some((t) => {
    try {
      return fs.realpathSync.native(path.resolve(t)) === fs.realpathSync.native(resolved);
    } catch {
      return path.resolve(t) === resolved;
    }
  });
}

const GL = () => (process.env.VW_GL || 'angle-egl').toLowerCase() as ChromiumOptions['gl'];

export function chromiumOptions(allowedOriginUrl?: string): ChromiumOptions {
  let hostResolverRules = LOOPBACK_ONLY_HOST_RULES;
  if (allowedOriginUrl) {
    const parsed = assertLoopbackServeUrl(allowedOriginUrl);
    if (parsed) {
      hostResolverRules = `MAP * ~NOTFOUND , EXCLUDE ${parsed.hostname} , EXCLUDE 127.0.0.1 , EXCLUDE localhost , EXCLUDE [::1]`;
    }
  }
  return {
    gl: GL(),
    ignoreCertificateErrors: false,
    enableMultiProcessOnLinux: true,
    disableWebSecurity: false,
    allowFileAccessFromFiles: false,
    hostResolverRules,
  };
}

/** 允许 angle-egl 失败时回退 swangle：返回 [主选项, 回退选项 | null]。 */
export function chromiumAttempts(allowedOriginUrl?: string): ChromiumOptions[] {
  const first = chromiumOptions(allowedOriginUrl);
  if (first.gl === 'swangle') return [first];
  return [first, { ...first, gl: 'swangle' }];
}

export function rendererFingerprint() {
  let remotion = '?',
    renderer = '?';
  try {
    const pkg = JSON.parse(read(path.resolve(HERE, '../../../../package.json')));
    remotion = pkg.dependencies?.remotion || '?';
    renderer = pkg.dependencies?.['@remotion/renderer'] || '?';
  } catch {
    /* 包信息拿不到也不影响渲染 */
  }
  return {
    remotion,
    renderer,
    cacheKeyVersion: 1,
    chrome: chromeExecutable() || '(auto)',
    gl: GL(),
    cpus: Math.max(
      1,
      typeof os.availableParallelism === 'function' ? os.availableParallelism() : os.cpus().length,
    ),
  };
}

export { ENTRY };
