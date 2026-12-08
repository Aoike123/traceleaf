// Controlled Chromium isolation: sandbox policy, flag sanitization, loopback-only
// proxy, and the only launcher the renderer is allowed to use. Remotion's own
// crash-relaunch launcher injects direct/no-sandbox flags, so the render executor
// wraps renderMedia in the launch guard (./launch-guard.ts) to neutralize that fallback.
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { chromeExecutable } from './chrome-discovery.ts';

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
  /** Actual argv reported by CDP, when the pinned browser supports it. */
  verifiedCommandLine?: string[];
  close: () => Promise<void>;
}

export class BrowserIsolationViolationError extends Error {
  readonly code = 'CHROMIUM_ISOLATION_VIOLATION';

  constructor(message: string) {
    super(message);
    this.name = 'BrowserIsolationViolationError';
  }
}

export const LOOPBACK_ONLY_HOST_RULES =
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
 * if `internalOpenBrowser` is invoked directly. Windows has no portable shell wrapper;
 * there the process-level launch guard performs the same enforcement.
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

/**
 * Reads the browser's real argv through CDP. Returns undefined only when the pinned
 * browser does not expose `Browser.getBrowserCommandLine`; callers that require proof
 * of the actual launch must treat undefined as a failure.
 */
export async function readBrowserCommandLine(
  browser: IsolatedBrowserInstance,
): Promise<string[] | undefined> {
  const connection = browser.connection;
  if (!connection?.send) return undefined;
  try {
    const response = await connection.send('Browser.getBrowserCommandLine');
    const payload = (response as { value?: unknown } | undefined)?.value ?? response;
    const args = (payload as { arguments?: unknown } | undefined)?.arguments;
    const parsed = Array.isArray(args)
      ? args.filter((arg): arg is string => typeof arg === 'string')
      : undefined;
    return parsed && parsed.length > 0 ? parsed : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Fails closed when the actual browser argv contains a sandbox/proxy bypass or is
 * missing the loopback-only host rules and isolation proxy this worker installed.
 */
export function assertIsolatedBrowserCommandLine(
  commandLine: readonly string[],
  opts: {
    allowedOriginUrl?: string;
    proxyUrl?: string;
    sandboxPolicy?: ChromiumSandboxPolicy;
  } = {},
): void {
  const sandboxPolicy = opts.sandboxPolicy ?? resolveChromiumSandboxPolicy();
  const args = commandLine.map((arg) => arg.trim()).filter(Boolean);
  const lower = args.map((arg) => arg.toLowerCase());
  const violation = (detail: string): never => {
    throw new BrowserIsolationViolationError(
      `browser launch violated isolation policy (${detail}): ${args.join(' ')}`,
    );
  };

  if (sandboxPolicy.sandboxEnabled) {
    if (lower.some((arg) => arg === '--no-sandbox' || arg === '--disable-setuid-sandbox')) {
      violation('sandbox-disabling flag present');
    }
  }
  for (const prefix of [
    '--no-zygote',
    '--disable-web-security',
    '--allow-file-access-from-files',
    '--allow-running-insecure-content',
    '--ignore-certificate-errors',
    '--no-proxy-server',
  ]) {
    if (lower.some((arg) => arg.startsWith(prefix))) violation(`${prefix} present`);
  }
  if (lower.some((arg) => arg.includes('direct://') || arg === '--proxy-bypass-list=*')) {
    violation('direct proxy bypass present');
  }
  const expectedBypass = '--proxy-bypass-list=127.0.0.1;localhost;[::1]';
  const hostRules = lower.find((arg) => arg.startsWith('--host-resolver-rules='));
  if (!hostRules || !hostRules.includes('map * ~notfound')) {
    violation('loopback-only host resolver rules missing');
  }
  if (opts.proxyUrl) {
    assertLoopbackServeUrl(opts.proxyUrl);
    const expectedProxy = `--proxy-server=${opts.proxyUrl}`.toLowerCase();
    if (!lower.includes(expectedProxy)) violation('isolation proxy missing');
    if (!lower.includes(expectedBypass)) violation('loopback proxy bypass list missing');
  }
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

    const verifiedCommandLine = await readBrowserCommandLine(browser);
    if (verifiedCommandLine) {
      try {
        assertIsolatedBrowserCommandLine(verifiedCommandLine, {
          allowedOriginUrl: opts.allowedOriginUrl,
          proxyUrl: opts.proxyUrl,
          sandboxPolicy,
        });
      } catch (err) {
        await browser.close({ silent: true }).catch(() => {});
        throw err;
      }
    }

    return {
      browser,
      executablePath,
      spawnArgs,
      userDataDir,
      sandboxPolicy,
      ...(verifiedCommandLine ? { verifiedCommandLine } : {}),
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
