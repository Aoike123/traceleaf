import fs from 'node:fs';
import path from 'node:path';

export class PathGuardError extends Error {
  readonly code = 'PATH_GUARD_VIOLATION';

  constructor(message: string) {
    super(message);
    this.name = 'PathGuardError';
  }
}

function containsUncOrControl(raw: string): boolean {
  if (raw.includes('\0')) return true;
  if (raw.startsWith('\\\\') || raw.startsWith('//')) return true;
  return false;
}

function isWithinNormalized(rootResolved: string, candidateResolved: string): boolean {
  const rel = path.relative(rootResolved, candidateResolved);
  if (rel === '') return true;
  if (rel === '..' || rel.startsWith(`..${path.sep}`)) return false;
  if (path.isAbsolute(rel)) return false;
  return true;
}

function resolveRealRoot(rootDir: string): string {
  if (!rootDir || containsUncOrControl(rootDir)) {
    throw new PathGuardError('invalid root_path: empty, NUL byte, or UNC path');
  }
  const absRoot = path.resolve(rootDir);
  if (!fs.existsSync(absRoot)) {
    throw new PathGuardError(`workspace root does not exist: ${absRoot}`);
  }
  return fs.realpathSync.native(absRoot);
}

function resolveExistingAncestorRealpath(targetAbs: string): { realAncestor: string; trailing: string[] } {
  const trailing: string[] = [];
  let cursor = targetAbs;
  while (!fs.existsSync(cursor)) {
    const parent = path.dirname(cursor);
    if (parent === cursor) {
      throw new PathGuardError(`cannot resolve existing ancestor for ${targetAbs}`);
    }
    trailing.unshift(path.basename(cursor));
    cursor = parent;
  }
  return {
    realAncestor: fs.realpathSync.native(cursor),
    trailing,
  };
}

/**
 * Validates that `targetPath` resolves strictly inside `rootDir`, rejecting NUL bytes,
 * UNC paths, `..` traversal, and symlinks pointing outside the workspace root.
 */
export function assertPathWithinRoot(rootDir: string, targetPath: string): string {
  if (!targetPath || containsUncOrControl(targetPath)) {
    throw new PathGuardError('invalid target path: empty, NUL byte, or UNC path');
  }

  const realRoot = resolveRealRoot(rootDir);
  const absTarget = path.isAbsolute(targetPath)
    ? path.resolve(targetPath)
    : path.resolve(realRoot, targetPath);

  if (!isWithinNormalized(realRoot, absTarget)) {
    throw new PathGuardError(`path traversal blocked: ${targetPath}`);
  }

  if (fs.existsSync(absTarget)) {
    const realTarget = fs.realpathSync.native(absTarget);
    if (!isWithinNormalized(realRoot, realTarget)) {
      throw new PathGuardError(`symlink escape blocked: ${targetPath}`);
    }
    return realTarget;
  }

  const { realAncestor, trailing } = resolveExistingAncestorRealpath(absTarget);
  if (!isWithinNormalized(realRoot, realAncestor)) {
    throw new PathGuardError(`symlink ancestor escape blocked: ${targetPath}`);
  }
  const joined = path.join(realAncestor, ...trailing);
  if (!isWithinNormalized(realRoot, joined)) {
    throw new PathGuardError(`resolved path outside root: ${targetPath}`);
  }
  return joined;
}
