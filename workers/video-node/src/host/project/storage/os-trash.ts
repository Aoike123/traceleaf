import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

interface TrashCommand {
  command: string;
  args: string[];
  env?: NodeJS.ProcessEnv;
}

const windowsScript = [
  "$ErrorActionPreference = 'Stop'",
  'Add-Type -AssemblyName Microsoft.VisualBasic',
  '$target = $env:VW_TRASH_TARGET',
  'if ((Get-Item -LiteralPath $target -Force).PSIsContainer) {',
  "  [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteDirectory($target, 'OnlyErrorDialogs', 'SendToRecycleBin', 'ThrowException')",
  '} else {',
  "  [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($target, 'OnlyErrorDialogs', 'SendToRecycleBin', 'ThrowException')",
  '}',
].join('\n');

export function buildWindowsTrashExec(absPath: string): TrashCommand {
  return {
    command: 'powershell.exe',
    args: ['-NoProfile', '-NonInteractive', '-Command', windowsScript],
    env: { ...process.env, VW_TRASH_TARGET: absPath },
  };
}

export function buildMacosTrashExec(absPath: string): TrashCommand {
  const script =
    'on run argv\n tell application "Finder" to delete POSIX file (item 1 of argv)\nend run';
  return { command: 'osascript', args: ['-e', script, absPath] };
}

export function buildLinuxTrashPlan(absPath: string): TrashCommand[] {
  return [
    { command: 'gio', args: ['trash', '--', absPath] },
    { command: 'trash', args: [absPath] },
  ];
}

function checkTarget(input: string, projectRoot?: string): string {
  if (!path.isAbsolute(input)) throw new Error('Trash target must be an absolute path: ' + input);
  const abs = path.resolve(input);
  const stat = fs.lstatSync(abs, { throwIfNoEntry: false });
  if (!stat) throw new Error('Trash target does not exist: ' + abs);
  if (abs === path.parse(abs).root) throw new Error('Cannot trash a filesystem root: ' + abs);
  if (projectRoot !== undefined) {
    const root = fs.realpathSync.native(projectRoot);
    // Check the parent physically, while treating a leaf symlink as the item to move.
    const item = path.join(fs.realpathSync.native(path.dirname(abs)), path.basename(abs));
    const rel = path.relative(root, item);
    if (!rel || path.relative(path.resolve(projectRoot), abs) === '') {
      throw new Error('Cannot trash the project root: ' + abs);
    }
    if (path.isAbsolute(rel) || rel === '..' || rel.startsWith('..' + path.sep)) {
      throw new Error('Trash target is outside the project root: ' + abs);
    }
  }
  return abs;
}

function localDeletionDate(d: Date): string {
  const two = (v: number) => String(v).padStart(2, '0');
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
}

/** Freedesktop home trash. Publish a complete restore record before moving the bytes. */
export function trashToXdg(
  input: string,
  dataHome = process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local/share'),
): void {
  const abs = checkTarget(input);
  const root = path.join(dataHome, 'Trash');
  if (!path.isAbsolute(root))
    throw new Error('XDG trash requires an absolute data home: ' + dataHome);
  const files = path.join(root, 'files');
  const info = path.join(root, 'info');
  for (const directory of [root, files, info]) {
    fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
    if (!fs.lstatSync(directory).isDirectory())
      throw new Error('Unsafe XDG trash directory: ' + directory);
  }
  if (fs.lstatSync(abs).dev !== fs.statSync(files).dev) {
    throw new Error('Cannot move to XDG trash across filesystems: ' + abs);
  }
  const record =
    '[Trash Info]\nPath=' +
    abs.split('/').map(encodeURIComponent).join('/') +
    '\nDeletionDate=' +
    localDeletionDate(new Date()) +
    '\n';
  const temp = path.join(info, '.' + randomUUID() + '.tmp');
  const fd = fs.openSync(temp, 'wx', 0o600);
  try {
    try {
      fs.writeFileSync(fd, record);
    } finally {
      fs.closeSync(fd);
    }
    // A hard link publishes the completed metadata atomically with exclusive ownership of its name.
    let name = path.basename(abs);
    for (;;) {
      const destination = path.join(files, name);
      const metadata = path.join(info, name + '.trashinfo');
      if (!fs.lstatSync(destination, { throwIfNoEntry: false })) {
        try {
          fs.linkSync(temp, metadata);
        } catch (error) {
          if (!['EEXIST', 'ENAMETOOLONG'].includes((error as NodeJS.ErrnoException).code ?? ''))
            throw error;
          name = randomUUID();
          continue;
        }
        try {
          fs.renameSync(abs, destination);
        } catch (error) {
          fs.unlinkSync(metadata);
          throw error;
        }
        return;
      }
      name = randomUUID();
    }
  } finally {
    // A complete .trashinfo hardlink already belongs to the moved item. A temporary
    // link left by a cleanup failure must not turn that successful move into a failure.
    try {
      fs.unlinkSync(temp);
    } catch (error) {
      process.emitWarning('XDG trash temporary metadata cleanup failed: ' + String(error));
    }
  }
}

function run({ command, args, env }: TrashCommand, abs: string): boolean {
  const result = spawnSync(command, args, {
    encoding: 'utf8',
    env,
    windowsHide: true,
    shell: false,
    timeout: 120_000,
  });
  if ((result.error as NodeJS.ErrnoException | undefined)?.code === 'ENOENT') return false;
  if (result.error || result.status !== 0) {
    const detail =
      result.error?.message || result.stderr?.trim() || result.signal || 'exit ' + result.status;
    throw new Error(`${command} failed to trash ${abs}: ${detail}`);
  }
  return true;
}

export function trashToOsNative(
  absPath: string,
  opts?: { hook?: (abs: string) => void; projectRoot?: string },
): void {
  const abs = checkTarget(absPath, opts?.projectRoot);
  if (opts?.hook) {
    opts.hook(abs);
    return;
  }
  if (process.platform === 'win32' || process.platform === 'darwin') {
    const cmd =
      process.platform === 'win32' ? buildWindowsTrashExec(abs) : buildMacosTrashExec(abs);
    if (!run(cmd, abs)) throw new Error(`Cannot trash ${abs}: ${cmd.command} was not found`);
    return;
  }
  for (const cmd of buildLinuxTrashPlan(abs)) {
    if (run(cmd, abs)) return;
  }
  trashToXdg(abs);
}
