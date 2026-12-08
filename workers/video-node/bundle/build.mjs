import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

// This directory is overlaid on the installed worker root by Tauri.
const staging = path.dirname(fileURLToPath(import.meta.url));
const worker = path.dirname(staging);
const modules = path.join(staging, 'node_modules');
const release = process.argv.includes('--with-runtime');
const stagedWorker = path.join(staging, 'video-node');
if (release) {
  // Reproduce npm's locked workspace layout, including any nested versions.
  const root = path.resolve(worker, '../..');
  const install = fs.mkdtempSync(path.join(os.tmpdir(), 'meridian-worker-'));
  try {
    const workspace = 'workers/video-node';
    const lock = JSON.parse(fs.readFileSync(path.join(root, 'package-lock.json'), 'utf8'));
    const manifest = JSON.parse(fs.readFileSync(path.join(worker, 'package.json'), 'utf8'));
    // Install the worker as a local package so packaged dependencies retain their
    // locked nesting without creating a workspace junction on the build host.
    const localPackage = 'file:worker';
    const installRoot = { name: 'meridian-worker-runtime', dependencies: { [manifest.name]: localPackage } };
    const packageDir = `node_modules/${manifest.name}`;
    const packages = { '': installRoot, [packageDir]: { ...lock.packages[workspace], resolved: localPackage } };
    for (const [location, pkg] of Object.entries(lock.packages)) {
      if (location.startsWith('node_modules/') && !pkg.link) packages[location] = pkg;
      if (location.startsWith(workspace + '/node_modules/')) {
        packages[packageDir + location.slice(workspace.length)] = pkg;
      }
    }
    fs.mkdirSync(path.join(install, 'worker'));
    fs.writeFileSync(path.join(install, 'worker/package.json'), JSON.stringify(manifest));
    fs.writeFileSync(path.join(install, 'package.json'), JSON.stringify(installRoot));
    fs.writeFileSync(path.join(install, 'package-lock.json'), JSON.stringify({ lockfileVersion: lock.lockfileVersion, packages }));
    execFileSync(process.execPath, [
      process.env.npm_execpath, 'ci', '--prefix', install, '--workspaces=false', '--install-links',
      '--prefer-offline', '--omit=dev', '--no-audit', '--no-fund',
    ], { cwd: install, stdio: 'inherit' });

    const nested = path.join(stagedWorker, 'node_modules');
    fs.rmSync(nested, { recursive: true, force: true });
    const installedWorker = path.join(install, packageDir);
    if (fs.existsSync(path.join(installedWorker, 'node_modules'))) {
      fs.cpSync(path.join(installedWorker, 'node_modules'), nested, { recursive: true, verbatimSymlinks: true });
    }
    fs.rmSync(installedWorker, { recursive: true, force: true });
    fs.rmSync(modules, { recursive: true, force: true });
    fs.cpSync(path.join(install, 'node_modules'), modules, { recursive: true, verbatimSymlinks: true });
    const bin = path.join(stagedWorker, 'dist', 'bin');
    fs.mkdirSync(bin, { recursive: true });
    fs.copyFileSync(process.execPath, path.join(bin, process.platform === 'win32' ? 'node.exe' : 'node'));
  } finally {
    fs.rmSync(install, { recursive: true, force: true });
  }
}

const require = createRequire(path.join(release ? stagedWorker : worker, 'package.json'));
const { bundle } = require('@remotion/bundler');
const outDir = path.join(release ? stagedWorker : staging, 'dist', 'bundle');
await bundle({
  entryPoint: path.join(worker, 'src', 'host', 'export', 'remotion', 'entry.tsx'),
  rootDir: worker,
  outDir,
  enableCaching: false,
  webpackOverride: (config) => ({
    ...config,
    resolve: {
      ...config.resolve,
      modules: [...(release ? [path.join(stagedWorker, 'node_modules'), modules] : []), ...(config.resolve?.modules ?? ['node_modules'])],
    },
  }),
});
fs.writeFileSync(path.join(outDir, 'vw-bundle.json'), JSON.stringify({ format: 1 }));
