import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

function digest(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function digestFiles(root, names) {
  const entries = names.sort().map(name => [name, digest(fs.readFileSync(path.join(root, name)))]);
  return digest(JSON.stringify(entries));
}

export function sourceIdentity(root) {
  const git = args => execFileSync('git', args, { cwd: root, encoding: 'utf8', windowsHide: true });
  const paths = git(['ls-files', '--cached', '--others', '--exclude-standard', '-z', '--',
    'Cargo.*', '.cargo', 'rust-toolchain*', 'package*.json', 'crates', 'workers', 'apps/desktop',
    'apps/web', ':(exclude)apps/web/e2e', ':(exclude)apps/web/tests', ':(exclude)apps/web/scripts',
  ]).split('\0').filter(name => name && fs.existsSync(path.join(root, name)));
  return { commit: git(['rev-parse', 'HEAD']).trim(), source: digestFiles(root, paths) };
}

export function bindDesktopBuild(identity, exe, dist, reuse) {
  const names = fs.readdirSync(dist, { recursive: true }).filter(name => fs.statSync(path.join(dist, name)).isFile());
  const binding = JSON.stringify({ ...identity, dist: digestFiles(dist, names), binary: digest(fs.readFileSync(exe)) });
  const stamp = exe + '.e2e-sha256.json';
  if (reuse) {
    if (!fs.existsSync(stamp) || fs.readFileSync(stamp, 'utf8') !== binding) {
      throw new Error('Build identity mismatch. Run test:e2e:tauri with MERIDIAN_SKIP_BUILD unset.');
    }
  } else {
    const temp = stamp + '.' + process.pid;
    fs.writeFileSync(temp, binding);
    fs.renameSync(temp, stamp);
  }
}
