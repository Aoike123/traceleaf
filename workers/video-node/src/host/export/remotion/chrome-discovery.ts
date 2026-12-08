// Locates the browser executable and verifies host-trusted bundle locations.
// This module stays dependency-free so both the bundler and browser-isolation
// layers can share it without an import cycle.
import fs from 'node:fs';
import path from 'node:path';
import { BUNDLE, STAGED_BUNDLE } from './bundle.ts';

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
