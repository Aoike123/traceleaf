// Remotion 运行时（公共设施）：打包（按源码 hash 缓存）、Chrome、GPU 选项、版本指纹。
// 整片导出用核心的 entry.tsx；节点包经 vw.remotion.bundle(自己的入口, 源码清单) 打自己的合成。
// 渲染缓存键要用到这里的值：源码、Remotion 版本、Chrome、GL 路径都影响像素。
import crypto from 'node:crypto';
import fs from 'node:fs';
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

export function chromeExecutable() {
  const explicit = process.env.VW_CHROME;
  if (explicit && fs.existsSync(explicit)) return explicit;
  return (
    [
      '/usr/bin/google-chrome',
      '/usr/bin/google-chrome-stable',
      '/usr/bin/chromium',
      '/usr/bin/chromium-browser',
      '/usr/bin/microsoft-edge',
    ].find((p) => fs.existsSync(p)) || undefined
  );
}

const LOOPBACK_ONLY_HOST_RULES =
  'MAP * ~NOTFOUND , EXCLUDE 127.0.0.1 , EXCLUDE localhost , EXCLUDE [::1]';

const FORBIDDEN_CHROMIUM_FLAG_PREFIXES = [
  '--no-sandbox',
  '--disable-setuid-sandbox',
  '--disable-web-security',
  '--allow-file-access-from-files',
  '--allow-running-insecure-content',
  '--ignore-certificate-errors',
  '--host-resolver-rules',
];

function isLoopbackHost(hostname: string): boolean {
  const clean = hostname.trim().replace(/^\[|\]$/g, '').toLowerCase();
  return clean === '127.0.0.1' || clean === 'localhost' || clean === '::1';
}

/**
 * Strips insecure Chromium launch flags (`--no-sandbox`, `--disable-web-security`, etc.)
 * and enforces loopback-only host resolution bound to the job's isolated local media server.
 */
export function sanitizeChromiumArgs(
  rawArgs: readonly string[] = [],
  allowedOriginUrl?: string,
): string[] {
  const filtered = rawArgs.filter((flag) => {
    const normalized = flag.trim().toLowerCase();
    return !FORBIDDEN_CHROMIUM_FLAG_PREFIXES.some((prefix) => normalized.startsWith(prefix));
  });
  if (allowedOriginUrl) {
    const parsed = assertLoopbackServeUrl(allowedOriginUrl);
    if (parsed) {
      filtered.push(
        `--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE ${parsed.hostname} , EXCLUDE 127.0.0.1 , EXCLUDE localhost , EXCLUDE [::1]`,
      );
      return filtered;
    }
  }
  filtered.push(`--host-resolver-rules=${LOOPBACK_ONLY_HOST_RULES}`);
  return filtered;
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
