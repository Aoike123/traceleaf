// Process-level launch guard. Remotion 4.0.541's crash-replacement path calls its
// own `internalOpenBrowser`, injecting `--no-sandbox` and direct-proxy flags. While a
// render is active this guard rewrites every Chromium spawn in-process through the
// same sanitizer used by the isolated launcher, and aborts launches that cannot be
// made compliant instead of silently letting them escape the sandbox.
import { createRequire, syncBuiltinESMExports } from 'node:module';
import path from 'node:path';
import {
  sanitizeChromiumArgs,
  type ChromiumSandboxPolicy,
} from './browser-isolation.ts';

export class UnisolatedBrowserLaunchError extends Error {
  readonly code = 'UNISOLATED_BROWSER_LAUNCH';

  constructor(message: string) {
    super(message);
    this.name = 'UnisolatedBrowserLaunchError';
  }
}

export interface ChromiumLaunchGuardContext {
  /** Exact executable paths owned by the active render (isolated or fallback). */
  executablePaths?: Array<string | undefined>;
  allowedOriginUrl?: string;
  proxyUrl: string;
  sandboxPolicy?: ChromiumSandboxPolicy;
}

type SpawnLike = (...args: any[]) => any;

interface ChildProcessModuleLike {
  spawn: SpawnLike;
}

const nodeRequire = createRequire(import.meta.url);
const contexts: ChromiumLaunchGuardContext[] = [];
let installed = false;
let originalSpawn: SpawnLike | undefined;

const CHROMIUM_BASENAMES = new Set([
  'chrome',
  'chrome.exe',
  'chrome-wrapper',
  'chromium',
  'chromium.exe',
  'chromium-browser',
  'google-chrome',
  'google-chrome-stable',
  'google chrome',
  'msedge',
  'msedge.exe',
  'microsoft-edge',
  'microsoft edge',
  'headless_shell',
  'headless_shell.exe',
  'chrome-headless-shell',
  'chrome-headless-shell.exe',
]);

function isChromiumLike(command: string): boolean {
  const base = path.basename(command).toLowerCase();
  return (
    CHROMIUM_BASENAMES.has(base) ||
    base.startsWith('chrome-headless-shell') ||
    base.startsWith('chromium-sandbox-wrapper')
  );
}

const SETPRIV_BASENAMES = new Set(['setpriv', 'setpriv.exe']);

function looksLikeChromiumLaunch(
  command: string,
  args: readonly string[] | undefined,
): boolean {
  if (isChromiumLike(command)) return true;
  // Remotion's Linux runner spawns Chromium through setpriv; match only that wrapper
  // so unrelated processes that merely take a chrome-named file argument are untouched.
  return SETPRIV_BASENAMES.has(path.basename(command).toLowerCase()) &&
    Boolean(args?.some(isChromiumLike));
}

function normalizePath(candidate: string): string {
  const resolved = path.resolve(candidate);
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
}

function findContext(
  command: string,
  args: readonly string[] | undefined,
): ChromiumLaunchGuardContext | undefined {
  // Remotion's Linux runner may spawn `/usr/bin/setpriv ... <chrome> <flags>`, so the
  // Chromium executable can be the command itself or an argument after the wrapper.
  const targets = [command, ...(args ?? [])];
  const proxyValue = args
    ?.find((arg) => arg.startsWith('--proxy-server='))
    ?.slice('--proxy-server='.length)
    .trim();
  // Prefer the guard whose isolation proxy is already present in the args. This keeps
  // concurrent renders from rewriting each other's isolated launch with a foreign policy.
  if (proxyValue) {
    for (let i = contexts.length - 1; i >= 0; i -= 1) {
      const context = contexts[i];
      if (context.proxyUrl === proxyValue) return context;
    }
  }
  for (let i = contexts.length - 1; i >= 0; i -= 1) {
    const context = contexts[i];
    if (
      targets.some((target) =>
        context.executablePaths?.some((p) => p && normalizePath(p) === normalizePath(target)),
      )
    ) {
      return context;
    }
  }
  return contexts.length > 0 && looksLikeChromiumLaunch(command, args)
    ? contexts[contexts.length - 1]
    : undefined;
}

function loadChildProcess(): ChildProcessModuleLike {
  return nodeRequire('node:child_process') as ChildProcessModuleLike;
}

function install(): void {
  if (installed) return;
  const childProcess = loadChildProcess();
  originalSpawn = childProcess.spawn;
  childProcess.spawn = function guardedSpawn(
    this: unknown,
    command: string,
    argsOrOptions?: unknown,
    options?: unknown,
  ) {
    const args = Array.isArray(argsOrOptions) ? (argsOrOptions as string[]) : undefined;
    const spawnOptions = Array.isArray(argsOrOptions) ? options : argsOrOptions;
    const context = findContext(command, args);
    if (!context) {
      if (contexts.length > 0 && looksLikeChromiumLaunch(command, args)) {
        throw new UnisolatedBrowserLaunchError(
          `blocked Chromium launch without an active isolation policy: ${command}`,
        );
      }
      return originalSpawn!.call(this, command, argsOrOptions, options);
    }
    let sanitized: string[];
    try {
      sanitized = sanitizeChromiumArgs(
        args ?? [],
        context.allowedOriginUrl,
        context.proxyUrl,
        context.sandboxPolicy,
      );
    } catch (cause) {
      throw new UnisolatedBrowserLaunchError(
        `blocked Chromium launch that could not satisfy isolation policy: ${
          cause instanceof Error ? cause.message : String(cause)
        }`,
      );
    }
    return originalSpawn!.call(this, command, sanitized, spawnOptions);
  };
  installed = true;
  syncBuiltinESMExports();
}
function uninstall(): void {
  if (!installed) return;
  const childProcess = loadChildProcess();
  if (originalSpawn) childProcess.spawn = originalSpawn;
  originalSpawn = undefined;
  installed = false;
  syncBuiltinESMExports();
}

/**
 * Runs `fn` with the Chromium launch guard active. Concurrent renders may stack
 * contexts; any matching executable uses its own policy, and every other Chromium
 * spawn falls back to the newest active policy (all policies are loopback-only).
 */
export async function withChromiumLaunchGuard<T>(
  context: ChromiumLaunchGuardContext,
  fn: () => Promise<T>,
): Promise<T> {
  contexts.push(context);
  try {
    install();
    return await fn();
  } finally {
    const index = contexts.lastIndexOf(context);
    if (index >= 0) contexts.splice(index, 1);
    if (contexts.length === 0) uninstall();
  }
}
