// Remotion runtime entry point: bundle helpers, Chrome discovery, GPU options and
// version fingerprint. Browser isolation lives in ./browser-isolation.ts and the
// process-level crash-relaunch guard in ./launch-guard.ts; the exports here preserve
// the stable runtime.ts contract used by the render executor and tests.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { LOOPBACK_ONLY_HOST_RULES, assertLoopbackServeUrl } from './browser-isolation.ts';
import type { ChromiumOptions } from './browser-isolation.ts';
import { chromeExecutable, isHostTrustedBundleDir } from './chrome-discovery.ts';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const read = (f: string): string => fs.readFileSync(f, 'utf8');

export { ENTRY, getBundle, runtimeDiagnostics, sourceHash } from './bundle.ts';
export { assertLoopbackServeUrl };
export { chromeExecutable, isHostTrustedBundleDir };
export {
  BrowserIsolationViolationError,
  assertIsolatedBrowserCommandLine,
  buildHostResolverRules,
  buildIsolatedChromiumArgs,
  createChromiumLauncherWrapper,
  launchIsolatedBrowser,
  readBrowserCommandLine,
  resolveChromiumSandboxPolicy,
  sanitizeChromiumArgs,
  startLoopbackIsolationProxy,
} from './browser-isolation.ts';
export type {
  BlockedOutboundAttempt,
  ChromiumSandboxPolicy,
  IsolatedBrowserInstance,
  IsolatedBrowserLaunchResult,
  LoopbackIsolationProxy,
} from './browser-isolation.ts';
export type { ChromiumOptions };
export {
  UnisolatedBrowserLaunchError,
  withChromiumLaunchGuard,
} from './launch-guard.ts';
export type { ChromiumLaunchGuardContext } from './launch-guard.ts';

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

/** Allows an angle-egl failure to fall back to swangle: [primary, fallback]. */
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
    /* package metadata is optional for rendering */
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
