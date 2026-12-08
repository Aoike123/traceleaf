// Remotion bundling: prebuilt bundle discovery, source hashing, and dev bundling.
// Kept separate from browser isolation so bundle provenance and Chromium policy can
// be reviewed independently.
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

interface RemotionBundlerModule {
  bundle: (options: {
    entryPoint: string;
    onProgress?: (progress: number) => void;
    enableCaching?: boolean;
  }) => Promise<string>;
}

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const ENTRY = path.join(HERE, 'entry.tsx');
export const BUNDLE = path.resolve(HERE, '../../../../dist/bundle');
export const STAGED_BUNDLE = path.resolve(HERE, '../../../../bundle/dist/bundle');

function defaultEntry(): string {
  return (
    process.env.VW_REMOTION_BUNDLE?.trim() ||
    [BUNDLE, STAGED_BUNDLE].find((p) => fs.existsSync(p)) ||
    ENTRY
  );
}

const bundles = new Map<string, Promise<string>>(); // entry + source hash -> Promise<serveUrl>

const read = (f: string): string => fs.readFileSync(f, 'utf8');

// A published bundle is a static directory handed straight to the renderer;
// the dev entry point is still compiled from source.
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

/** Content hash of the sources or prebuilt directory; moving a bundle does not invalidate it. */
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

/** Bundle a Remotion entry point; `sources` participate in the cache hash. */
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
    // Keep only the most recent bundles so dev source changes do not pin every old build.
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
