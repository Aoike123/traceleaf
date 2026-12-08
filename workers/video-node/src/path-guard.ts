import fs from 'node:fs';
import path from 'node:path';

export class PathGuardError extends Error {
  readonly code = 'PATH_GUARD_VIOLATION';

  constructor(message: string) {
    super(message);
    this.name = 'PathGuardError';
  }
}

const WINDOWS_DEVICE_NAMES = new Set([
  'NUL',
  'CON',
  'PRN',
  'AUX',
  'CONIN$',
  'CONOUT$',
]);

function isWindowsReservedName(segment: string): boolean {
  if (process.platform !== 'win32') return false;
  if (segment.endsWith(' ') || segment.endsWith('.')) return true;
  if (/[:*?<>|"]/.test(segment)) return true;
  const stem = segment.split('.')[0]?.trimEnd().toUpperCase() ?? '';
  if (WINDOWS_DEVICE_NAMES.has(stem)) return true;
  if (/^(COM|LPT)[1-9¹²³]$/.test(stem)) return true;
  return false;
}

function containsUncOrControl(raw: string): boolean {
  if (raw.includes('\0')) return true;
  if (raw.startsWith('\\\\') || raw.startsWith('//')) return true;
  for (let i = 0; i < raw.length; i++) {
    if (raw.charCodeAt(i) < 0x20) return true;
  }
  return false;
}

function hasTildePrefix(raw: string): boolean {
  const trimmed = raw.trimStart();
  return trimmed === '~' || trimmed.startsWith('~/') || trimmed.startsWith('~\\');
}

function hasParentTraversalSegment(raw: string): boolean {
  return raw.split(/[/\\]/).some((seg) => seg === '..');
}

function validateSpelling(raw: string, allowAbsolutePrefix: boolean): void {
  if (!raw || !raw.trim()) {
    throw new PathGuardError('invalid path: empty');
  }
  if (containsUncOrControl(raw) || hasTildePrefix(raw) || hasParentTraversalSegment(raw)) {
    throw new PathGuardError(`unsafe path spelling blocked: ${raw}`);
  }
  const normalized = raw.replaceAll('\\', '/');
  const segments = normalized.split('/');
  for (let i = 0; i < segments.length; i++) {
    const seg = segments[i];
    if (!seg || seg === '.') continue;
    // Allow Windows drive prefix like "C:" on the very first segment when absolute paths are permitted.
    if (allowAbsolutePrefix && i === 0 && /^[A-Za-z]:$/.test(seg)) {
      continue;
    }
    if (/[:*?<>|"]/.test(seg) || isWindowsReservedName(seg)) {
      throw new PathGuardError(`unsafe path segment blocked: ${raw}`);
    }
  }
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

export function assertNoSymlinkAncestors(rawPath: string): void {
  let cursor = path.resolve(rawPath);
  while (true) {
    const lstat = fs.lstatSync(cursor, { throwIfNoEntry: false });
    if (lstat?.isSymbolicLink()) {
      throw new PathGuardError(`symlink/reparse ancestor blocked: ${rawPath}`);
    }
    const parent = path.dirname(cursor);
    if (parent === cursor) break;
    cursor = parent;
  }
}

function resolveRealRoot(rootDir: string): string {
  validateSpelling(rootDir, true);
  const absRoot = path.resolve(rootDir);
  if (!fs.existsSync(absRoot)) {
    throw new PathGuardError(`workspace root does not exist: ${absRoot}`);
  }
  assertNoSymlinkAncestors(absRoot);
  const realRoot = fs.realpathSync.native(absRoot);
  const stat = fs.statSync(realRoot);
  if (!stat.isDirectory()) {
    throw new PathGuardError(`workspace root is not a directory: ${absRoot}`);
  }
  return realRoot;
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
 * plus remaining relative segments), rejecting empty, NUL, UNC, traversal, and dangling symlink paths.
 */
export function resolveCanonicalPath(rawTarget: string): string {
  validateSpelling(rawTarget, true);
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

function normalizeNtfsSegment(segment: string): string {
  const beforeAds = segment.split(':')[0] ?? segment;
  return beforeAds.replace(/[.\s]+$/g, '').toLowerCase();
}

export function assertNoHiddenMetadataSegments(relPath: string): void {
  const parts = relPath.replaceAll('\\', '/').split('/');
  for (const seg of parts) {
    if (!seg || seg === '.') continue;
    const norm = normalizeNtfsSegment(seg);
    if (norm === '.meridian' || norm === '.vw' || norm === '.git') {
      throw new PathGuardError(`reserved workspace directory forbidden: ${relPath}`);
    }
  }
}

function resolveRelativeSegments(
  realRoot: string,
  absRoot: string,
  rawTarget: string,
): string[] {
  let rel: string;
  if (path.isAbsolute(rawTarget)) {
    const absTarget = path.resolve(rawTarget);
    if (isWithinNormalized(realRoot, absTarget)) {
      rel = path.relative(realRoot, absTarget);
    } else if (isWithinNormalized(absRoot, absTarget)) {
      rel = path.relative(absRoot, absTarget);
    } else {
      throw new PathGuardError(`path traversal blocked: ${rawTarget}`);
    }
  } else {
    rel = rawTarget;
  }
  return rel
    .replaceAll('\\', '/')
    .split('/')
    .filter((seg) => seg.length > 0 && seg !== '.');
}

/**
 * Validates that `targetPath` resolves strictly inside `rootDir`, rejecting NUL bytes,
 * UNC paths, `..` traversal, dangling symlinks, and symlinks pointing outside the workspace root.
 */
export function assertPathWithinRoot(
  rootDir: string,
  targetPath: string,
  options: { allowSymlinkLeaf?: boolean } = {},
): string {
  validateSpelling(targetPath, path.isAbsolute(targetPath));

  const realRoot = resolveRealRoot(rootDir);
  const absRoot = path.resolve(rootDir);
  const segments = resolveRelativeSegments(realRoot, absRoot, targetPath);

  let rawCursor = realRoot;
  for (let i = 0; i < segments.length; i++) {
    const seg = segments[i];
    const isLeaf = i === segments.length - 1;
    rawCursor = path.join(rawCursor, seg);
    const lstat = fs.lstatSync(rawCursor, { throwIfNoEntry: false });
    if (lstat?.isSymbolicLink()) {
      if (isLeaf && !options.allowSymlinkLeaf) {
        throw new PathGuardError(`symlink target blocked: ${targetPath}`);
      }
      if (!fs.existsSync(rawCursor)) {
        throw new PathGuardError(`dangling symlink blocked: ${targetPath}`);
      }
      const realStep = fs.realpathSync.native(rawCursor);
      if (!isWithinNormalized(realRoot, realStep)) {
        throw new PathGuardError(`symlink escape blocked: ${targetPath}`);
      }
      rawCursor = realStep;
    }
  }

  const absTarget = path.join(realRoot, ...segments);
  if (!isWithinNormalized(realRoot, absTarget)) {
    throw new PathGuardError(`path traversal blocked: ${targetPath}`);
  }

  const targetLstat = fs.lstatSync(absTarget, { throwIfNoEntry: false });
  if (targetLstat) {
    if (targetLstat.isSymbolicLink()) {
      if (!options.allowSymlinkLeaf) {
        throw new PathGuardError(`symlink target blocked: ${targetPath}`);
      }
      if (!fs.existsSync(absTarget)) {
        throw new PathGuardError(`dangling symlink blocked: ${targetPath}`);
      }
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
 * Resolves `rawTarget` inside `rootPath` after checking symlink leaf policy on the raw path
 * BEFORE `realpath`, and rejects `.meridian` / `.vw` segments on both raw and resolved paths.
 */
export function resolveSafeWorkspacePath(
  rootPath: string,
  rawTarget: string,
  options: { allowRoot?: boolean; allowSymlinkLeaf?: boolean } = {},
): { realRoot: string; absPath: string; relPath: string } {
  validateSpelling(rawTarget, path.isAbsolute(rawTarget));
  if (!path.isAbsolute(rawTarget)) {
    assertNoHiddenMetadataSegments(rawTarget);
  }
  const realRoot = assertPathWithinRoot(rootPath, '.', { allowSymlinkLeaf: false });
  const absPath = assertPathWithinRoot(rootPath, rawTarget, {
    allowSymlinkLeaf: options.allowSymlinkLeaf ?? false,
  });
  const relPath = path.relative(realRoot, absPath).replaceAll('\\', '/');
  if (!options.allowRoot && (!relPath || relPath === '.')) {
    throw new PathGuardError('target path must point inside workspace');
  }
  if (relPath && relPath !== '.') {
    assertNoHiddenMetadataSegments(relPath);
  }
  return { realRoot, absPath, relPath };
}

function sameFileIdentity(a: fs.Stats | fs.BigIntStats, b: fs.Stats | fs.BigIntStats): boolean {
  const inoA = Number(a.ino);
  const inoB = Number(b.ino);
  if (inoA > 0 && inoB > 0) {
    return Number(a.dev) === Number(b.dev) && inoA === inoB;
  }
  return a.size === b.size && a.mtimeMs === b.mtimeMs;
}

/**
 * Opens an existing regular non-symlink workspace file via `fs.promises.open` with `O_NOFOLLOW`
 * and re-verifies the opened handle `(dev, ino)` identity before returning.
 */
export async function openVerifiedRegularFile(
  rootPath: string,
  rawTarget: string,
): Promise<{ handle: fs.promises.FileHandle; absPath: string; relPath: string; realRoot: string }> {
  const resolved = resolveSafeWorkspacePath(rootPath, rawTarget, {
    allowRoot: false,
    allowSymlinkLeaf: false,
  });
  const rawCandidate = path.isAbsolute(rawTarget)
    ? path.resolve(rawTarget)
    : path.resolve(resolved.realRoot, rawTarget);
  const rawLstat = fs.lstatSync(rawCandidate, { throwIfNoEntry: false });
  if (rawLstat?.isSymbolicLink()) {
    throw new PathGuardError(`symlink target blocked: ${rawTarget}`);
  }
  const preLstat = fs.lstatSync(resolved.absPath);
  if (preLstat.isSymbolicLink() || !preLstat.isFile()) {
    throw new PathGuardError(`target is not a verified regular file: ${rawTarget}`);
  }
  const noFollow = fs.constants.O_NOFOLLOW ?? 0;
  let handle: fs.promises.FileHandle;
  try {
    handle = await fs.promises.open(resolved.absPath, fs.constants.O_RDONLY | noFollow);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException)?.code;
    if (code === 'ELOOP') {
      throw new PathGuardError(`symlink target blocked: ${rawTarget}`);
    }
    throw err;
  }
  try {
    const stat = await handle.stat();
    if (!stat.isFile()) {
      throw new PathGuardError(`target is not a regular file: ${rawTarget}`);
    }
    const postLstat = fs.lstatSync(resolved.absPath);
    if (postLstat.isSymbolicLink() || !postLstat.isFile()) {
      throw new PathGuardError(`symlink target blocked: ${rawTarget}`);
    }
    if (!sameFileIdentity(preLstat, stat) || !sameFileIdentity(stat, postLstat)) {
      throw new PathGuardError(`file identity changed during open (TOCTOU blocked): ${rawTarget}`);
    }
    if (rawLstat && !sameFileIdentity(rawLstat, stat)) {
      throw new PathGuardError(`leaf identity mismatch before/after open (TOCTOU blocked): ${rawTarget}`);
    }
    return {
      handle,
      absPath: resolved.absPath,
      relPath: resolved.relPath,
      realRoot: resolved.realRoot,
    };
  } catch (err) {
    await handle.close().catch(() => {});
    throw err;
  }
}
