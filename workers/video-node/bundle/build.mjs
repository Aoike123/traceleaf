import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// This directory is overlaid on the installed worker root by Tauri.
const staging = path.dirname(fileURLToPath(import.meta.url));
const worker = path.dirname(staging);
const modules = path.join(staging, 'node_modules');
if (process.argv.includes('--with-runtime')) {
  // Hoisted workspace dependencies are outside the Tauri resource tree.
  const { dependencies } = JSON.parse(fs.readFileSync(path.join(worker, 'package.json'), 'utf8'));
  execFileSync(process.execPath, [
    process.env.npm_execpath, 'install', '--prefix', staging, '--workspaces=false',
    '--no-save', '--no-package-lock', '--prefer-offline', '--no-audit', '--no-fund', '--omit=dev',
    ...Object.entries(dependencies).map(([pkg, version]) => `${pkg}@${version}`),
  ], { stdio: 'inherit' });
}

const { bundle } = await import('@remotion/bundler');
const outDir = path.join(staging, 'dist', 'bundle');
await bundle({
  entryPoint: path.join(worker, 'src', 'host', 'export', 'remotion', 'entry.tsx'),
  rootDir: worker,
  outDir,
  enableCaching: false,
  webpackOverride: (config) => ({
    ...config,
    resolve: {
      ...config.resolve,
      modules: [modules, ...(config.resolve?.modules ?? ['node_modules'])],
    },
  }),
});
fs.writeFileSync(path.join(outDir, 'vw-bundle.json'), JSON.stringify({ format: 1 }));
