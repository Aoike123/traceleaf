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

export function isWithinNormalized(rootResolved: string, candidateResolved: string): boolean {
  const rel = path.relative(rootResolved, candidateResolved);
  if (rel === '') return true;
  if (rel === '..' || rel.startsWith(`..${path.sep}`)) return false;
  if (path.isAbsolute(rel)) return false;
  return true;
}

export function isSameResolvedPath(a: string, b: string): boolean {
  return path.relative(a, b) === '';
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

function resolveExistingAncestorRealpath(
  targetAbs: string,
  rawTarget: string,
): { realAncestor: string; trailing: string[] } {
  const trailing: string[] = [];
  let cursor = targetAbs;
  while (true) {
    const lstat = fs.lstatSync(cursor, { throwIfNoEntry: false });
    if (lstat) {
      if (lstat.isSymbolicLink() && !fs.existsSync(cursor)) {
        throw new PathGuardError(`dangling symlink blocked: ${rawTarget}`);
      }
      return {
        realAncestor: fs.realpathSync.native(cursor),
        trailing,
      };
    }
    const parent = path.dirname(cursor);
    if (parent === cursor) {
      throw new PathGuardError(`cannot resolve existing ancestor for ${targetAbs}`);
    }
    trailing.unshift(path.basename(cursor));
    cursor = parent;
  }
}

/**
 * Resolves the canonical filesystem path of `rawTarget` (realpath of nearest existing ancestor
 * plus remaining relative segments), rejecting empty, NUL, UNC, and dangling symlink paths.
 */
export function resolveCanonicalPath(rawTarget: string): string {
  if (!rawTarget || containsUncOrControl(rawTarget)) {
    throw new PathGuardError('invalid path: empty, NUL byte, or UNC path');
  }
  const absTarget = path.resolve(rawTarget);
  const targetLstat = fs.lstatSync(absTarget, { throwIfNoEntry: false });
  if (targetLstat) {
    if (targetLstat.isSymbolicLink() && !fs.existsSync(absTarget)) {
      throw new PathGuardError(`dangling symlink blocked: ${rawTarget}`);
    }
    return fs.realpathSync.native(absTarget);
  }
  const { realAncestor, trailing } = resolveExistingAncestorRealpath(absTarget, rawTarget);
  return path.join(realAncestor, ...trailing);
}

export function assertNoHiddenMetadataSegments(relPath: string): void {
  const parts = relPath.replaceAll('\\', '/').split('/');
  for (const seg of parts) {
    const lower = seg.toLowerCase();
    if (lower === '.meridian' || lower === '.vw') {
      throw new PathGuardError(`hidden metadata directory forbidden inside workspace: ${relPath}`);
    }
  }
}

/**
 * Validates that `targetPath` resolves strictly inside `rootDir`, rejecting NUL bytes,
 * UNC paths, `..` traversal, dangling symlinks, and symlinks pointing outside the workspace root.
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

  const targetLstat = fs.lstatSync(absTarget, { throwIfNoEntry: false });
  if (targetLstat) {
    if (targetLstat.isSymbolicLink() && !fs.existsSync(absTarget)) {
      throw new PathGuardError(`dangling symlink blocked: ${targetPath}`);
    }
    const realTarget = fs.realpathSync.native(absTarget);
    if (!isWithinNormalized(realRoot, realTarget)) {
      throw new PathGuardError(`symlink escape blocked: ${targetPath}`);
    }
    return realTarget;
  }

  const { realAncestor, trailing } = resolveExistingAncestorRealpath(absTarget, targetPath);
  if (!isWithinNormalized(realRoot, realAncestor)) {
    throw new PathGuardError(`symlink ancestor escape blocked: ${targetPath}`);
  }
  const joined = path.join(realAncestor, ...trailing);
  if (!isWithinNormalized(realRoot, joined)) {
    throw new PathGuardError(`resolved path outside root: ${targetPath}`);
  }
  return joined;
}

/**
 * Resolves `rawTarget` inside `rootPath` after symlink resolution, rejects `.meridian` / `.vw`
 * segments on both relative inputs and resolved paths, and rejects symlink leaf targets.
 */
export function resolveSafeWorkspacePath(
  rootPath: string,
  rawTarget: string,
  options: { allowRoot?: boolean; allowSymlinkLeaf?: boolean } = {},
): { realRoot: string; absPath: string; relPath: string } {
  if (!rawTarget || containsUncOrControl(rawTarget)) {
    throw new PathGuardError('invalid target path: empty, NUL byte, or UNC path');
  }
  if (!path.isAbsolute(rawTarget)) {
    assertNoHiddenMetadataSegments(rawTarget);
  }
  const realRoot = assertPathWithinRoot(rootPath, '.');
  const absPath = assertPathWithinRoot(rootPath, rawTarget);
  const relPath = path.relative(realRoot, absPath).replaceAll('\\', '/');
  if (!options.allowRoot && (!relPath || relPath === '.')) {
    throw new PathGuardError('target path must point inside workspace');
  }
  if (relPath && relPath !== '.') {
    assertNoHiddenMetadataSegments(relPath);
  }
  if (!options.allowSymlinkLeaf) {
    const leafStat = fs.lstatSync(absPath, { throwIfNoEntry: false });
    if (leafStat?.isSymbolicLink()) {
      throw new PathGuardError(`symlink target blocked: ${rawTarget}`);
    }
  }
  return { realRoot, absPath, relPath };
}
